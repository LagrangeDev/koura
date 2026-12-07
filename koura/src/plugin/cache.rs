use std::{future::Future, sync::Arc};

use crate::{
    common::{Bot, Cache, FriendCache, GroupCache},
    plugin::{Plugin, PluginBuilder, PluginDeps, UidResolver},
    utils::InternedStr,
};

impl UidResolver for Cache {
    fn resolve_uid(&self, uin: i64) -> Option<InternedStr> {
        self.friends().get_uid(uin)
    }

    fn resolve_uin(&self, uid: &str) -> Option<i64> {
        self.friends().get_uin(uid)
    }
}

/// Extension trait exposing [`CachePlugin`] queries and refresh actions on [`Bot`].
pub trait CacheBotExt {
    fn cache(&self) -> Option<&Arc<Cache>>;
    fn friends(&self) -> Arc<FriendCache>;
    fn groups(&self) -> Arc<GroupCache>;
    fn refresh_friends(&self) -> impl Future<Output = anyhow::Result<(usize, usize)>> + Send;
    fn refresh_group_info(&self) -> impl Future<Output = anyhow::Result<usize>> + Send;
    fn refresh_group_members(
        &self,
        group: i64,
    ) -> impl Future<Output = anyhow::Result<usize>> + Send;
}

impl CacheBotExt for Bot {
    fn cache(&self) -> Option<&Arc<Cache>> {
        self.extensions().get::<Arc<Cache>>()
    }

    fn friends(&self) -> Arc<FriendCache> {
        self.cache()
            .map(|c| c.friends())
            .unwrap_or_else(|| Arc::new(FriendCache::default()))
    }

    fn groups(&self) -> Arc<GroupCache> {
        self.cache()
            .map(|c| c.groups())
            .unwrap_or_else(|| Arc::new(GroupCache::default()))
    }

    async fn refresh_friends(&self) -> anyhow::Result<(usize, usize)> {
        let cache = self
            .cache()
            .ok_or_else(|| anyhow::anyhow!("CachePlugin is not registered"))?;
        cache.refresh_friends(self.service()).await
    }

    async fn refresh_group_info(&self) -> anyhow::Result<usize> {
        let cache = self
            .cache()
            .ok_or_else(|| anyhow::anyhow!("CachePlugin is not registered"))?;
        cache.refresh_group_info(self.service()).await
    }

    async fn refresh_group_members(&self, group: i64) -> anyhow::Result<usize> {
        let cache = self
            .cache()
            .ok_or_else(|| anyhow::anyhow!("CachePlugin is not registered"))?;
        cache.refresh_group_members(self.service(), group).await
    }
}

/// Built-in contact cache plugin registering both `Arc<Cache>` and `Arc<dyn UidResolver>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CachePlugin;

impl Plugin for CachePlugin {
    fn name(&self) -> &'static str {
        "koura.cache"
    }

    fn declare(&self, deps: &mut PluginDeps) {
        deps.provides::<Arc<Cache>>()
            .provides::<Arc<dyn UidResolver>>();
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        let cache = Arc::new(Cache::new());
        let resolver: Arc<dyn UidResolver> = cache.clone();
        app.insert_extension(cache);
        app.insert_extension(resolver);
        Ok(())
    }
}
