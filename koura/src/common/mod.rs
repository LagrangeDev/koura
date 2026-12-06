mod cache;
pub(crate) mod session;
mod sign;

use std::{fmt::Debug, future::Future};

pub use cache::{Cache, FriendCache, GroupCache};
pub use koura_core::{
    App, Bot, BotBuilder, ConnEvent, ConnState, Context, DisconnectReason, Extensions,
    NetworkConfig, PacketError, SsoAuth, sign::DEFAULT_PC_CMD_LIST,
};
pub use koura_types::{AppInfo, Protocol, Sig, WtLoginSdkInfo, entity};
pub use session::{AccountInfo, DeviceInfo, FileSessionStore, SessionData};
pub use sign::{GenericSign, Sign, SignContext, SsoSecureInfo};

use crate::{event::SessionUpdated, plugin::StandardPlugins};

/// Convenience extension adding [`StandardPlugins`] mounting helpers to [`BotBuilder`].
pub trait BotBuilderExt: Sized {
    /// Mounts the default [`StandardPlugins`] bundle.
    fn standard_plugins(self) -> Self;

    /// Mounts [`StandardPlugins`] configured with the given [`SessionData`].
    fn with_session(self, session: SessionData) -> Self;
}

impl BotBuilderExt for BotBuilder {
    fn standard_plugins(self) -> Self {
        self.plugins(StandardPlugins::new())
    }

    fn with_session(self, session: SessionData) -> Self {
        self.plugins(StandardPlugins::new().session(session))
    }
}

/// Convenience extension adding `SessionUpdated` subscription to [`App`].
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
