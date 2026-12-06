mod cache;
mod heartbeat;
pub(crate) mod highway;
mod message;
pub(crate) mod session;

pub use cache::{CacheBotExt, CachePlugin};
pub use heartbeat::HeartbeatPlugin;
pub use highway::{HighwayBotExt, HighwayPlugin};
pub use koura_core::plugin::{
    Plugin, PluginBuilder, PluginGroup, PluginGroupBuilder, PluginValidateContext, UidResolver,
};
pub use message::MessagePlugin;
pub use session::{SessionBotExt, SessionManager, SessionPlugin};

use crate::common::SessionData;

/// Standard battery-included plugins for an NTQQ [`Bot`](crate::common::Bot):
/// `SessionPlugin`, `CachePlugin`, `HighwayPlugin`, `MessagePlugin`, and `HeartbeatPlugin`.
pub struct StandardPlugins {
    builder: PluginGroupBuilder,
}

impl Default for StandardPlugins {
    fn default() -> Self {
        Self::new()
    }
}

impl StandardPlugins {
    pub fn new() -> Self {
        let builder = PluginGroupBuilder::new()
            .set(SessionPlugin::default())
            .set(CachePlugin)
            .set(HighwayPlugin::default())
            .set(MessagePlugin)
            .set(HeartbeatPlugin::default());
        Self { builder }
    }

    pub fn session(self, session: SessionData) -> Self {
        self.set(SessionPlugin::new(session))
    }

    pub fn set<P: Plugin>(mut self, plugin: P) -> Self {
        self.builder = self.builder.set(plugin);
        self
    }

    pub fn disable<P: Plugin>(mut self) -> Self {
        self.builder = self.builder.disable::<P>();
        self
    }
}

impl PluginGroup for StandardPlugins {
    fn build(self) -> PluginGroupBuilder {
        self.builder
    }
}

