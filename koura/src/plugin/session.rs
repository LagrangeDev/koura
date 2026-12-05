use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use koura_proto::service::v2::KickNtReq;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{InstrumentationScope, KeyValue, global, metrics::Gauge};
use prost::Message;
use tracing::{error, info, warn};

use crate::{
    common::{Bot, ConnState, DisconnectReason, Session},
    event::{BotOffline, KickEvent, OfflineReason, SessionExpired},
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
    fn session(&self) -> Option<&Arc<Session>>;
    fn session_manager(&self) -> Option<&Arc<SessionManager>>;
    fn is_online(&self) -> bool;
    fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    );
    fn can_fast_login(&self) -> bool;
}

impl SessionBotExt for Bot {
    fn session(&self) -> Option<&Arc<Session>> {
        self.extensions().get::<Arc<Session>>()
    }

    fn session_manager(&self) -> Option<&Arc<SessionManager>> {
        self.extensions().get::<Arc<SessionManager>>()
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

pub(crate) fn require_bot_session(bot: &Bot) -> anyhow::Result<&Arc<Session>> {
    bot.session()
        .ok_or_else(|| anyhow::anyhow!("SessionPlugin is not registered"))
}

pub(crate) fn set_bot_desired_online(bot: &Bot, desired: bool) {
    if let Some(manager) = bot.session_manager() {
        manager.set_desired_online(desired);
    }
}

/// Runtime online/session state owned by [`SessionPlugin`] and stored in `Extensions`.
pub struct SessionManager {
    session: Arc<Session>,
    online: AtomicBool,
    desired_online: AtomicBool,
    online_epoch: AtomicU64,
    #[cfg(feature = "opentelemetry")]
    metrics: SessionMetrics,
}

impl SessionManager {
    pub fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            online: AtomicBool::new(false),
            desired_online: AtomicBool::new(false),
            online_epoch: AtomicU64::new(0),
            #[cfg(feature = "opentelemetry")]
            metrics: SessionMetrics::new(),
        }
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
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
        let sigs = self.session.wlogin_sigs.load();
        !sigs.a2.is_empty() && !sigs.d2.is_empty()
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
                KeyValue::new("uin", self.session.uin()),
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
                    KeyValue::new("uin", self.session.uin()),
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
                    KeyValue::new("uin", self.session.uin()),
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
                    KeyValue::new("uin", self.session.uin()),
                    KeyValue::new("reason", "shutdown"),
                ],
            );
            bot.emit(BotOffline {
                reason: OfflineReason::Shutdown,
            });
        }
    }
}

/// Built-in session plugin managing `Session`, `SsoAuth` sync, `KickNT`, `EmptyEvent`,
/// and automatic online restoration on reconnect.
pub struct SessionPlugin {
    session: Arc<Session>,
}

impl Default for SessionPlugin {
    fn default() -> Self {
        Self::new(rand::random())
    }
}

impl SessionPlugin {
    pub fn new(session: Session) -> Self {
        Self {
            session: Arc::new(session),
        }
    }

    pub fn from_arc(session: Arc<Session>) -> Self {
        Self { session }
    }
}

impl Plugin for SessionPlugin {
    fn name(&self) -> &'static str {
        "koura.session"
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        self.session.sync_sso_auth();
        app.set_sso_auth(self.session.sso_auth_store());

        let manager = Arc::new(SessionManager::new(self.session.clone()));
        app.insert_extension(self.session.clone());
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
        if !ctx.extensions().contains::<Arc<Session>>() {
            anyhow::bail!("SessionPlugin requires Arc<Session> in extensions");
        }
        if !ctx.extensions().contains::<Arc<SessionManager>>() {
            anyhow::bail!("SessionPlugin requires Arc<SessionManager> in extensions");
        }
        if !ctx.push_router().contains(KICK_NT_COMMAND) {
            anyhow::bail!("SessionPlugin requires `{KICK_NT_COMMAND}` push route");
        }
        Ok(())
    }
}
