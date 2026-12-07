mod data;
mod file;
mod manager;

use std::{fmt::Debug, future::Future, sync::Arc};

pub(crate) use data::WLoginSigs;
pub use data::{AccountInfo, DeviceInfo, SessionData};
pub use file::FileSessionStore;
use koura_proto::service::v2::KickNtReq;
pub use manager::SessionManager;
use prost::Message;

use crate::{
    common::{App, Bot, Context},
    event::{Event, KickEvent, SessionExpired},
    plugin::{Plugin, PluginBuilder, PluginDeps, PluginValidateContext},
};

pub const KICK_NT_COMMAND: &str = "trpc.qq_new_tech.status_svc.StatusService.KickNT";
pub const EMPTY_PUSH_COMMAND: &str = "";

/// Emitted whenever persistent [`SessionData`] is updated with a new immutable snapshot.
#[derive(Debug, Clone)]
pub struct SessionUpdated {
    pub session: Arc<SessionData>,
}

impl Event for SessionUpdated {
    const NAME: &'static str = "session_updated";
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

/// Convenience extension adding [`SessionUpdated`] subscription to [`App`].
pub trait AppSessionExt<S: Send + Sync + 'static>: Sized {
    fn on_session_updated<F, Fut, Err>(self, f: F) -> Self
    where
        F: Fn(Context<S>, SessionUpdated) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Err>> + Send + 'static,
        Err: Debug;
}

impl<S: Send + Sync + 'static> AppSessionExt<S> for App<S> {
    fn on_session_updated<F, Fut, Err>(self, f: F) -> Self
    where
        F: Fn(Context<S>, SessionUpdated) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Err>> + Send + 'static,
        Err: Debug,
    {
        self.on::<SessionUpdated, F, Fut, Err>(f)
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

    fn declare(&self, deps: &mut PluginDeps) {
        deps.provides::<Arc<SessionManager>>();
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
