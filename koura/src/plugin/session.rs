use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use arc_swap::ArcSwap;
use koura_proto::service::v2::KickNtReq;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{InstrumentationScope, KeyValue, global, metrics::Gauge};
use prost::Message;
use tracing::{error, info, warn};

use crate::{
    common::{
        Bot, ConnState, DisconnectReason, SessionData, SsoAuth,
        session::LoginState,
    },
    event::{BotOffline, KickEvent, OfflineReason, SessionExpired, SessionUpdated},
    plugin::{Plugin, PluginBuilder, PluginValidateContext},
    service::login::{RegisterError, try_online},
};

pub const KICK_NT_COMMAND: &str = "trpc.qq_new_tech.status_svc.StatusService.KickNT";
pub const EMPTY_PUSH_COMMAND: &str = "";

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

/// Extension trait exposing [`SessionPlugin`] state on [`Bot`].
pub trait SessionBotExt {
    fn session_manager(&self) -> Option<&Arc<SessionManager>>;
    fn session(&self) -> Option<Arc<SessionData>>;
    fn is_online(&self) -> bool;
    fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    );
    fn can_fast_login(&self) -> bool;
}

impl SessionBotExt for Bot {
    fn session_manager(&self) -> Option<&Arc<SessionManager>> {
        self.extensions().get::<Arc<SessionManager>>()
    }

    fn session(&self) -> Option<Arc<SessionData>> {
        self.session_manager().map(|manager| manager.snapshot())
    }

    fn is_online(&self) -> bool {
        self.session_manager()
            .is_some_and(|manager| manager.is_online())
    }

    fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    ) {
        if let Some(manager) = self.session_manager() {
            manager.set_online(
                online,
                #[cfg(feature = "opentelemetry")]
                reason,
            );
        }
    }

    fn can_fast_login(&self) -> bool {
        if let Some(manager) = self.session_manager() {
            manager.can_fast_login()
        } else {
            let auth = self.service().sso_auth();
            !auth.a2.is_empty() && !auth.d2.is_empty()
        }
    }
}

pub(crate) fn require_bot_session_manager(bot: &Bot) -> anyhow::Result<&Arc<SessionManager>> {
    bot.session_manager()
        .ok_or_else(|| anyhow::anyhow!("SessionPlugin is not registered"))
}

pub(crate) fn set_bot_desired_online(bot: &Bot, desired: bool) {
    if let Some(manager) = bot.session_manager() {
        manager.set_desired_online(desired);
    }
}

/// Single runtime source of truth for session state owned by [`SessionPlugin`] and stored in
/// `Extensions`.
///
/// Reads are lock-free via `ArcSwap`; writes are serialized internally so `SessionData` and the
/// projected `SsoAuth` shared with `koura-core` remain strictly consistent. Persistence is left
/// entirely to user code via [`SessionUpdated`] or [`SessionManager::snapshot`].
pub struct SessionManager {
    data: ArcSwap<SessionData>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    write_lock: StdMutex<()>,
    login_state: LoginState,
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
            login_state: LoginState::new(),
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

    pub fn device_name(&self) -> String {
        self.data.load().device.device_name.clone()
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

    /// Clears account profile, login credentials, and ephemeral login handshake state while
    /// preserving device identity, and syncs `SsoAuth`.
    pub fn reset(&self) -> Arc<SessionData> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = (**self.data.load()).clone();
        next.clear_credentials();
        self.login_state.reset();
        let next_auth = Arc::new(next.to_sso_auth());
        let next_data = Arc::new(next);
        self.data.store(next_data.clone());
        self.sso_auth.store(next_auth);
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

    pub(crate) fn login_state(&self) -> &LoginState {
        &self.login_state
    }

    /// Atomically mutates [`SessionData`] and syncs the projected [`SsoAuth`].
    /// If `f` returns `Err`, neither `data` nor `sso_auth` is modified.
    pub(crate) fn update<F>(&self, f: F) -> anyhow::Result<Arc<SessionData>>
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
    pub(crate) fn commit<F>(&self, bot: &Bot, f: F) -> anyhow::Result<Arc<SessionData>>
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

    fn handle_network_disconnect(&self, bot: &Bot, generation: u64, reason: &DisconnectReason) {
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

    async fn handle_reconnected(&self, bot: &Bot, generation: u64) {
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

    fn handle_shutdown(&self, bot: &Bot) {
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

/// Built-in session plugin managing [`SessionManager`], `SsoAuth` projection, `KickNT`,
/// `EmptyEvent`, and automatic online restoration on reconnect.
#[derive(Debug, Clone)]
pub struct SessionPlugin {
    data: SessionData,
}

impl Default for SessionPlugin {
    fn default() -> Self {
        Self::new(SessionData::new())
    }
}

impl SessionPlugin {
    pub fn new(data: SessionData) -> Self {
        Self { data }
    }
}

impl Plugin for SessionPlugin {
    fn name(&self) -> &'static str {
        "koura.session"
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        let manager = Arc::new(SessionManager::new(self.data.clone()));
        app.set_sso_auth(manager.sso_auth_store());
        app.insert_extension(manager.clone());

        let kick_manager = manager.clone();
        app.push_router().register_fn(KICK_NT_COMMAND, move |ctx| {
            let e = KickNtReq::decode(ctx.packet.data.as_ref())?;
            let title = e.tips_title.unwrap_or_default();
            let info = e.tips_info.unwrap_or_default();
            ctx.emit(KickEvent {
                title: title.clone(),
                info: info.clone(),
            });
            kick_manager.handle_kick(ctx.bot, title, info);
            Ok(())
        });

        app.push_router().register_fn(EMPTY_PUSH_COMMAND, |ctx| {
            if ctx.packet.ret_code == -10001 {
                ctx.emit(SessionExpired {
                    msg: ctx.packet.extra.clone(),
                });
            }
            Ok(())
        });

        let disc_manager = manager.clone();
        app.on_disconnected(move |bot, generation, reason| {
            disc_manager.handle_network_disconnect(bot, generation, reason);
        });

        let conn_manager = manager.clone();
        app.on_connected(move |bot, generation| {
            let manager = conn_manager.clone();
            async move {
                manager.handle_reconnected(&bot, generation).await;
            }
        });

        let shutdown_manager = manager;
        app.on_shutdown(move |bot| {
            shutdown_manager.handle_shutdown(bot);
        });

        Ok(())
    }

    fn validate(&self, ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
        if !ctx.extensions().contains::<Arc<SessionManager>>() {
            anyhow::bail!("SessionPlugin requires Arc<SessionManager> in extensions");
        }
        if !ctx.push_router().contains(KICK_NT_COMMAND) {
            anyhow::bail!("SessionPlugin requires `{KICK_NT_COMMAND}` push route");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;

    #[test]
    fn update_syncs_sso_auth_atomically_and_rolls_back_on_error() {
        let initial = SessionData::new();
        let initial_guid = initial.device.guid;
        let manager = SessionManager::new(initial);

        assert!(!manager.can_fast_login());
        assert_eq!(manager.sso_auth_store().load().guid, initial_guid);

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
    fn reset_clears_credentials_and_login_state_but_keeps_device() {
        let initial = SessionData::new();
        let guid = initial.device.guid;
        let device_name = initial.device.device_name.clone();
        let manager = SessionManager::new(initial);

        manager
            .update(|data| {
                data.account.uin = 20002;
                data.account.uid = "u_20002".to_string();
                data.sigs.a2 = Bytes::from_static(b"a2");
                data.sigs.d2 = Bytes::from_static(b"d2");
                Ok(())
            })
            .unwrap();
        manager.login_state().update_flow(|flow| {
            flow.tlv104 = Bytes::from_static(b"temp104");
        });

        let after_reset = manager.reset();
        assert_eq!(after_reset.device.guid, guid);
        assert_eq!(after_reset.device.device_name, device_name);
        assert_eq!(after_reset.uin(), 0);
        assert!(after_reset.uid().is_empty());
        assert!(!manager.can_fast_login());
        assert!(manager.login_state().flow_snapshot().tlv104.is_empty());

        let auth = manager.sso_auth_store().load();
        assert_eq!(auth.uin, 0);
        assert!(auth.a2.is_empty());
        assert_eq!(auth.guid, guid);
    }
}
