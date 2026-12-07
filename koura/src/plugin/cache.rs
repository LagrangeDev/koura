use std::{
    borrow::Borrow,
    future::Future,
    hash::{Hash, Hasher},
    sync::Arc,
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use dashmap::DashMap;
use tokio::sync::Mutex;

use crate::{
    common::{
        Bot,
        entity::{Friend, FriendCategory, Group, GroupMember, Stranger},
    },
    plugin::{Plugin, PluginBuilder, PluginDeps, UidResolver},
    service::{ServiceContext, SystemServiceExt},
    utils::InternedStr,
};

#[derive(Clone, PartialEq, Eq)]
struct UidKey(InternedStr);

impl From<InternedStr> for UidKey {
    fn from(id: InternedStr) -> Self {
        UidKey(id)
    }
}

impl Borrow<str> for UidKey {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl Hash for UidKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

#[derive(Default)]
pub struct Cache {
    friend_lock: Mutex<()>,
    group_lock: DashMap<i64, Arc<Mutex<()>>>,
    group_info_lock: Mutex<()>,

    friend_cache: ArcSwap<FriendCache>,
    group_cache: Arc<GroupCache>,
    #[allow(unused)]
    strangers: ArcSwap<AHashMap<i64, Stranger>>,
}

impl Cache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn friends(&self) -> Arc<FriendCache> {
        self.friend_cache.load_full()
    }

    pub fn groups(&self) -> Arc<GroupCache> {
        self.group_cache.clone()
    }

    /// 刷新好友列表缓存
    pub async fn refresh_friends(&self, service: &ServiceContext) -> anyhow::Result<(usize, usize)> {
        let _guard = self.friend_lock.lock().await;
        let (friends, categories) = service.fetch_friends().await?;
        let (friends_count, categories_count) = (friends.len(), categories.len());
        let mut new_uid2uin: AHashMap<UidKey, i64> = AHashMap::with_capacity(friends_count);
        let mut new_friends: AHashMap<i64, Friend> = AHashMap::with_capacity(friends_count);
        let mut new_categories: AHashMap<i32, FriendCategory> =
            AHashMap::with_capacity(categories_count);
        for friend in friends {
            new_uid2uin.insert(friend.uid.clone().into(), friend.uin);
            new_friends.insert(friend.uin, friend);
        }
        for category in categories {
            new_categories.insert(category.id, category);
        }
        self.friend_cache.store(Arc::new(FriendCache {
            uid2uin: new_uid2uin,
            friends: new_friends,
            categories: new_categories,
        }));
        Ok((friends_count, categories_count))
    }

    /// 刷新群列表缓存
    pub async fn refresh_group_info(&self, service: &ServiceContext) -> anyhow::Result<usize> {
        let _guard = self.group_info_lock.lock().await;
        let groups = service.fetch_groups().await?;
        let groups_count = groups.len();
        let mut new_groups: AHashMap<i64, Group> = AHashMap::with_capacity(groups_count);
        for group in groups {
            new_groups.insert(group.uin, group);
        }
        self.group_cache.groups.store(Arc::new(new_groups));
        Ok(groups_count)
    }

    /// 刷新群成员缓存
    pub async fn refresh_group_members(
        &self,
        service: &ServiceContext,
        group: i64,
    ) -> anyhow::Result<usize> {
        let lock = self
            .group_lock
            .entry(group)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;
        let members = service.fetch_members(group).await?;
        let members_count = members.len();
        let mut new_members: AHashMap<i64, Arc<GroupMember>> =
            AHashMap::with_capacity(members_count);
        for member in members {
            new_members.insert(member.uin, Arc::new(member));
        }
        self.group_cache
            .members
            .insert(group, Arc::new(new_members));
        Ok(members_count)
    }
}

#[derive(Default)]
pub struct FriendCache {
    uid2uin: AHashMap<UidKey, i64>,
    friends: AHashMap<i64, Friend>,
    #[allow(unused)]
    categories: AHashMap<i32, FriendCategory>,
}

impl FriendCache {
    /// 通过uid获取uin
    pub fn get_uin(&self, uid: impl AsRef<str>) -> Option<i64> {
        self.uid2uin.get(uid.as_ref()).copied()
    }

    pub fn get_uin_required(&self, uid: impl AsRef<str>) -> anyhow::Result<i64> {
        let uid = uid.as_ref();
        self.get_uin(uid)
            .ok_or_else(|| anyhow::anyhow!("not found uin for {}", uid))
    }

    /// 获取好友uid
    pub fn get_uid(&self, uin: i64) -> Option<InternedStr> {
        self.friends.get(&uin).map(|f| f.uid.clone())
    }

    pub fn get_uid_required(&self, uin: i64) -> anyhow::Result<InternedStr> {
        self.get_uid(uin)
            .ok_or_else(|| anyhow::anyhow!("not found uid for {}", uin))
    }

    /// 获取好友信息
    pub fn get(&self, uin: i64) -> anyhow::Result<Option<Friend>> {
        Ok(self.friends.get(&uin).cloned())
    }
}

#[derive(Default)]
pub struct GroupCache {
    /// 群信息
    groups: ArcSwap<AHashMap<i64, Group>>,
    /// 群成员
    members: DashMap<i64, Arc<AHashMap<i64, Arc<GroupMember>>>>,
}

impl GroupCache {
    pub fn get(&self, group: i64) -> Option<Group> {
        self.groups.load().get(&group).cloned()
    }

    pub fn get_member(&self, group: i64, uin: i64) -> Option<Arc<GroupMember>> {
        self.members.get(&group).and_then(|t| t.get(&uin).cloned())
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
