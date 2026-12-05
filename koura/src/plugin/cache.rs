use std::sync::Arc;

use crate::{
    common::Cache,
    plugin::{Plugin, PluginBuilder},
    utils::InternedStr,
};

/// Resolves between QQ `uin` and NT `uid` without coupling callers to a specific cache backend.
pub trait UidResolver: Send + Sync + 'static {
    fn resolve_uid(&self, uin: i64) -> Option<InternedStr>;
    fn resolve_uin(&self, uid: &str) -> Option<i64>;

    fn resolve_uid_required(&self, uin: i64) -> anyhow::Result<InternedStr> {
        self.resolve_uid(uin)
            .ok_or_else(|| anyhow::anyhow!("not found uid for {uin}"))
    }
}

impl UidResolver for Cache {
    fn resolve_uid(&self, uin: i64) -> Option<InternedStr> {
        self.friends().get_uid(uin)
    }

    fn resolve_uin(&self, uid: &str) -> Option<i64> {
        self.friends().get_uin(uid)
    }
}

/// Built-in contact cache plugin registering both `Arc<Cache>` and `Arc<dyn UidResolver>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CachePlugin;

impl Plugin for CachePlugin {
    fn name(&self) -> &'static str {
        "koura.cache"
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        let cache = Arc::new(Cache::new());
        let resolver: Arc<dyn UidResolver> = cache.clone();
        app.insert_extension(cache);
        app.insert_extension(resolver);
        Ok(())
    }
}
