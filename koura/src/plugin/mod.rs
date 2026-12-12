pub mod cache;
pub mod heartbeat;
pub mod highway;
pub mod message;
pub mod session;

pub use cache::{Cache, CacheBotExt, CachePlugin, FriendCache, GroupCache};
pub use heartbeat::HeartbeatPlugin;
pub use highway::{
    DEFAULT_BLOCK_SIZE, DEFAULT_MAX_UPLOAD_CONCURRENCY, DEFAULT_SERVICE_TYPE, DEFAULT_TICKET_TTL,
    HighwayBotExt, HighwayClient, HighwayConfig, HighwayFrame, HighwayPlugin, HighwayTransport,
    HighwayTransportError, HighwayUploadTarget, HttpHighwayTransport,
};
pub use koura_core::plugin::{
    Plugin, PluginBuilder, PluginDependencyError, PluginDeps, PluginGroup, PluginGroupBuilder,
    PluginValidateContext, TypeKey, UidResolver,
};
pub use message::MessagePlugin;
pub use session::{
    AccountInfo, AppSessionExt, FileSessionStore, SessionBotExt, SessionData, SessionManager,
    SessionPlugin, SessionUpdated,
};

use crate::common::BotBuilder;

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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bytes::Bytes;

    use super::*;
    use crate::{
        common::{AppInfo, Bot, DeviceInfo, Protocol, Sig, WtLoginSdkInfo},
        utils::InternedStr,
    };

    fn test_app_info() -> AppInfo {
        AppInfo {
            current_version: "1.0.0".into(),
            pt_version: "2.0.0".into(),
            sso_version: 23,
            package_name: "test.pkg".into(),
            apk_signature_md5: Bytes::new(),
            sdk_info: WtLoginSdkInfo {
                sdk_build_time: 0,
                sdk_version: "0.0.1".into(),
                misc_bitmap: 0,
                sub_sigmap: 0,
                main_sigmap: Sig::empty(),
            },
            app_id: 1,
            sub_app_id: 1,
            qua: "TEST".into(),
            app_client_version: 1,
            protocol: Protocol::MACOS,
        }
    }

    fn test_device_info() -> DeviceInfo {
        DeviceInfo::random("Test", "", "", "test")
    }

    #[test]
    fn heartbeat_always_builds_after_session_regardless_of_registration_order() {
        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(HeartbeatPlugin::new())
            .plugin(SessionPlugin::default())
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["koura.session", "koura.heartbeat"]);
    }

    #[test]
    fn heartbeat_can_run_without_session_plugin() {
        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(HeartbeatPlugin::new())
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["koura.heartbeat"]);
    }

    #[test]
    fn standard_plugins_validate_and_custom_uid_resolver_works() {
        struct CustomResolver;
        impl UidResolver for CustomResolver {
            fn resolve_uid(&self, _uin: i64) -> Option<InternedStr> {
                None
            }
            fn resolve_uin(&self, _uid: &str) -> Option<i64> {
                None
            }
        }

        struct CustomResolverPlugin;
        impl Plugin for CustomResolverPlugin {
            fn name(&self) -> &'static str {
                "custom.resolver"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<Arc<dyn UidResolver>>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let resolver: Arc<dyn UidResolver> = Arc::new(CustomResolver);
                app.insert_extension(resolver);
                Ok(())
            }
        }

        struct NeedsUidResolver;
        impl Plugin for NeedsUidResolver {
            fn name(&self) -> &'static str {
                "needs.uid_resolver"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<Arc<dyn UidResolver>>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let _ = app.require_extension::<Arc<dyn UidResolver>>()?;
                Ok(())
            }
        }

        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(NeedsUidResolver)
            .plugins(StandardPlugins::new().disable::<CachePlugin>())
            .plugin(CustomResolverPlugin)
            .validate_plugins()
            .unwrap();

        let resolver_pos = order.iter().position(|&n| n == "custom.resolver").unwrap();
        let consumer_pos = order
            .iter()
            .position(|&n| n == "needs.uid_resolver")
            .unwrap();
        assert!(resolver_pos < consumer_pos);
    }
}
