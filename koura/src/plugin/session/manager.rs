use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use arc_swap::{ArcSwap, ArcSwapOption};
use bytes::Bytes;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{InstrumentationScope, KeyValue, global, metrics::Gauge};
use tracing::{error, info, warn};

use super::{SessionData, SessionUpdated};
use crate::{
    common::{Bot, ConnState, DisconnectReason, SsoAuth},
    event::{BotOffline, OfflineReason, SessionExpired},
    service::login::{RegisterError, try_online},
    utils::crypto::ecdh::EcdhClient,
};

#[cfg(feature = "opentelemetry")]
#[derive(Debug)]
struct SessionMetrics {
    online: Gauge<u64>,
}

#[cfg(feature = "opentelemetry")]
impl SessionMetrics {
    fn new() -> Self {
        let scope = InstrumentationScope::builder(env!("CARGO_PKG_NAME"))
            .with_version(env!("CARGO_PKG_VERSION"))
            .build();
        let meter = global::meter_with_scope(scope);
        let online = meter.u64_gauge("online").build();
        Self { online }
    }
}

/// Runtime-only key exchange session negotiated via `SsoKeyExchange` (not persisted in
/// [`SessionData`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyExchangeSession {
    pub session_ticket: Bytes,
    pub session_key: Bytes,
    pub expiration: u32,
}

/// Single runtime source of truth for session state owned by [`super::SessionPlugin`] and stored in
/// `Extensions`.
///
/// Reads are lock-free via `ArcSwap`; writes are serialized internally so `SessionData` and the
/// projected `SsoAuth` shared with `koura-core` remain strictly consistent. Persistence is left
/// entirely to user code via [`SessionUpdated`] or [`SessionManager::snapshot`].
pub struct SessionManager {
    data: ArcSwap<SessionData>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    write_lock: StdMutex<()>,
    ecdh: EcdhClient,
    key_exchange: ArcSwapOption<KeyExchangeSession>,
    online: AtomicBool,
    desired_online: AtomicBool,
    online_epoch: AtomicU64,
    #[cfg(feature = "opentelemetry")]
    metrics: SessionMetrics,
}

impl SessionManager {
    pub fn new(data: SessionData) -> Self {
        let sso_auth = Arc::new(ArcSwap::from_pointee(data.to_sso_auth()));
        Self {
            data: ArcSwap::from_pointee(data),
            sso_auth,
            write_lock: StdMutex::new(()),
            ecdh: EcdhClient::new(),
            key_exchange: ArcSwapOption::empty(),
            online: AtomicBool::new(false),
            desired_online: AtomicBool::new(false),
            online_epoch: AtomicU64::new(0),
            #[cfg(feature = "opentelemetry")]
            metrics: SessionMetrics::new(),
        }
    }

    /// Returns a consistent, immutable snapshot of the current [`SessionData`].
    pub fn snapshot(&self) -> Arc<SessionData> {
        self.data.load_full()
    }

    /// Returns the shared `SsoAuth` store projected automatically from [`SessionData`].
    pub fn sso_auth_store(&self) -> Arc<ArcSwap<SsoAuth>> {
        self.sso_auth.clone()
    }

    pub fn uin(&self) -> i64 {
        self.data.load().uin()
    }

    pub fn uid(&self) -> String {
        self.data.load().uid().to_owned()
    }

    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }

    pub fn desired_online(&self) -> bool {
        self.desired_online.load(Ordering::SeqCst)
    }

    pub fn online_epoch(&self) -> u64 {
        self.online_epoch.load(Ordering::SeqCst)
    }

    pub fn can_fast_login(&self) -> bool {
        self.data.load().can_fast_login()
    }

    /// Returns the runtime-only key exchange session negotiated via `SsoKeyExchange`, if any.
    pub fn key_exchange(&self) -> Option<Arc<KeyExchangeSession>> {
        self.key_exchange.load_full()
    }

    /// Updates the runtime-only key exchange session.
    pub fn set_key_exchange(&self, session: KeyExchangeSession) {
        self.key_exchange.store(Some(Arc::new(session)));
    }

    /// Clears account profile, login credentials, and runtime key exchange state, and syncs
    /// `SsoAuth`.
    pub fn reset(&self) -> Arc<SessionData> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = (**self.data.load()).clone();
        next.clear_credentials();
        let next_auth = Arc::new(next.to_sso_auth());
        let next_data = Arc::new(next);
        self.data.store(next_data.clone());
        self.sso_auth.store(next_auth);
        self.key_exchange.store(None);
        next_data
    }

    /// Same as [`SessionManager::reset`], and emits [`SessionUpdated`] with the new snapshot.
    pub fn reset_and_notify(&self, bot: &Bot) -> Arc<SessionData> {
        let snapshot = self.reset();
        bot.emit(SessionUpdated {
            session: snapshot.clone(),
        });
        snapshot
    }

    pub(crate) fn ecdh(&self) -> &EcdhClient {
        &self.ecdh
    }

    /// Atomically mutates [`SessionData`] and syncs the projected [`SsoAuth`].
    /// If `f` returns `Err`, neither `data` nor `sso_auth` is modified.
    pub fn update<F>(&self, f: F) -> anyhow::Result<Arc<SessionData>>
    where
        F: FnOnce(&mut SessionData) -> anyhow::Result<()>,
    {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = (**self.data.load()).clone();
        f(&mut next)?;
        let next_auth = Arc::new(next.to_sso_auth());
        let next_data = Arc::new(next);
        self.data.store(next_data.clone());
        self.sso_auth.store(next_auth);
        Ok(next_data)
    }

    /// Atomically updates [`SessionData`], syncs [`SsoAuth`], and emits [`SessionUpdated`] with
    /// the resulting immutable snapshot.
    pub fn commit<F>(&self, bot: &Bot, f: F) -> anyhow::Result<Arc<SessionData>>
    where
        F: FnOnce(&mut SessionData) -> anyhow::Result<()>,
    {
        let snapshot = self.update(f)?;
        bot.emit(SessionUpdated {
            session: snapshot.clone(),
        });
        Ok(snapshot)
    }

    pub(crate) fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    ) {
        self.online.store(online, Ordering::SeqCst);
        self.online_epoch.fetch_add(1, Ordering::SeqCst);
        #[cfg(feature = "opentelemetry")]
        self.metrics.online.record(
            online as u64,
            &[
                KeyValue::new("uin", self.uin()),
                KeyValue::new("reason", reason.unwrap_or_default()),
            ],
        );
    }

    pub(crate) fn set_desired_online(&self, desired: bool) {
        self.desired_online.store(desired, Ordering::SeqCst);
    }

    pub(crate) fn handle_kick(&self, bot: &Bot, title: String, message: String) {
        warn!(title = %title, message = %message, "bot kicked by server");
        self.set_desired_online(false);
        bot.request_shutdown();

        if self.online.swap(false, Ordering::SeqCst) {
            self.online_epoch.fetch_add(1, Ordering::SeqCst);
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "kicked"),
                ],
            );
            bot.emit(BotOffline {
                reason: OfflineReason::Kick { title, message },
            });
        }
    }

    pub(super) fn handle_session_expired(&self, bot: &Bot, msg: String) {
        warn!(msg = %msg, "session expired, clearing credentials");
        self.set_desired_online(false);

        #[cfg(feature = "opentelemetry")]
        let uin = self.uin();

        if self.online.swap(false, Ordering::SeqCst) {
            self.online_epoch.fetch_add(1, Ordering::SeqCst);
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", uin),
                    KeyValue::new("reason", "session_expired"),
                ],
            );
        }

        self.reset_and_notify(bot);
        bot.emit(SessionExpired { msg });
    }

    pub(super) fn handle_network_disconnect(
        &self,
        bot: &Bot,
        generation: u64,
        reason: &DisconnectReason,
    ) {
        if self.online.swap(false, Ordering::SeqCst) {
            self.online_epoch.fetch_add(1, Ordering::SeqCst);
            warn!(generation, ?reason, "bot offline due to network disconnect");
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "disconnected"),
                ],
            );
            bot.emit(BotOffline {
                reason: OfflineReason::Network,
            });
        }
    }

    pub(super) async fn handle_reconnected(&self, bot: &Bot, generation: u64) {
        if !self.desired_online() {
            return;
        }
        if !self.can_fast_login() {
            self.set_desired_online(false);
            bot.emit(SessionExpired {
                msg: "session missing after reconnect".to_string(),
            });
            return;
        }

        match try_online(bot).await {
            Ok(()) => {
                info!(generation, "bot restored online after reconnect");
            }
            Err(RegisterError::Transport(e)) => {
                warn!(
                    generation,
                    err = %e,
                    "register after reconnect failed due to transport error"
                );
                if self.desired_online()
                    && !bot.is_shutting_down()
                    && bot.service().conn_state() == ConnState::Connected
                {
                    bot.service()
                        .force_reconnect("restore_online transport error");
                }
            }
            Err(RegisterError::Rejected(msg)) => {
                error!(generation, msg = %msg, "register after reconnect rejected");
                self.set_desired_online(false);
                bot.emit(SessionExpired { msg });
            }
        }
    }

    pub(super) fn handle_shutdown(&self, bot: &Bot) {
        self.set_desired_online(false);
        if self.online.swap(false, Ordering::SeqCst) {
            self.online_epoch.fetch_add(1, Ordering::SeqCst);
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "shutdown"),
                ],
            );
            bot.emit(BotOffline {
                reason: OfflineReason::Shutdown,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    #[test]
    fn update_syncs_sso_auth_atomically_and_rolls_back_on_error() {
        let initial = SessionData::new();
        let manager = SessionManager::new(initial);

        assert!(!manager.can_fast_login());

        let snap = manager
            .update(|data| {
                data.account.uin = 10001;
                data.account.uid = "u_10001".to_string();
                data.sigs.a2 = Bytes::from_static(b"a2");
                data.sigs.d2 = Bytes::from_static(b"d2");
                data.sigs.d2_key = [3u8; 16];
                Ok(())
            })
            .expect("update should succeed");

        assert_eq!(snap.uin(), 10001);
        assert!(manager.can_fast_login());
        let auth = manager.sso_auth_store().load();
        assert_eq!(auth.uin, 10001);
        assert_eq!(auth.uid, "u_10001");
        assert_eq!(auth.a2, Bytes::from_static(b"a2"));
        assert_eq!(auth.d2, Bytes::from_static(b"d2"));
        assert_eq!(auth.d2_key, [3u8; 16]);

        // Failed update must leave both data and sso_auth untouched.
        let err = manager.update(|data| {
            data.account.uin = 99999;
            anyhow::bail!("boom");
        });
        assert!(err.is_err());
        assert_eq!(manager.uin(), 10001);
        assert_eq!(manager.sso_auth_store().load().uin, 10001);
    }

    #[test]
    fn reset_clears_credentials_and_syncs_sso_auth() {
        let manager = SessionManager::new(SessionData::new());
        assert!(manager.key_exchange().is_none());

        manager.set_key_exchange(KeyExchangeSession {
            session_ticket: Bytes::from_static(b"ticket"),
            session_key: Bytes::from_static(b"key"),
            expiration: 3600,
        });
        let ke = manager.key_exchange().expect("key exchange should be stored");
        assert_eq!(ke.session_ticket, Bytes::from_static(b"ticket"));
        assert_eq!(ke.session_key, Bytes::from_static(b"key"));
        assert_eq!(ke.expiration, 3600);

        manager
            .update(|data| {
                data.account.uin = 20002;
                data.account.uid = "u_20002".to_string();
                data.sigs.a2 = Bytes::from_static(b"a2");
                data.sigs.d2 = Bytes::from_static(b"d2");
                Ok(())
            })
            .unwrap();

        let after_reset = manager.reset();
        assert_eq!(after_reset.uin(), 0);
        assert!(after_reset.uid().is_empty());
        assert!(!manager.can_fast_login());
        assert!(manager.key_exchange().is_none());

        let auth = manager.sso_auth_store().load();
        assert_eq!(auth.uin, 0);
        assert!(auth.a2.is_empty());
    }
}
