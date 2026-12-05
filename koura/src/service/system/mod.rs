mod alive;
mod fetch_friend;
mod fetch_group;
mod fetch_member;
mod get_robot_uin_range;
mod group_reaction;
pub(crate) mod highway_session;
pub(crate) mod sso_heartbeat;

use std::{future::Future, time::Duration};

pub use group_reaction::Reaction;
pub use highway_session::HighwaySessionResp;

use crate::{
    common::{
        Bot,
        entity::{Friend, FriendCategory, Group, GroupMember},
    },
    service::ServiceContext,
};

pub trait SystemServiceExt {
    fn heart_beat(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn sso_heartbeat(&self) -> impl Future<Output = anyhow::Result<Duration>> + Send;
    fn get_highway_ticket(&self) -> impl Future<Output = anyhow::Result<HighwaySessionResp>> + Send;
    fn fetch_friends(
        &self,
    ) -> impl Future<Output = anyhow::Result<(Vec<Friend>, Vec<FriendCategory>)>> + Send;
    fn fetch_groups(&self) -> impl Future<Output = anyhow::Result<Vec<Group>>> + Send;
    fn fetch_members(
        &self,
        group: i64,
    ) -> impl Future<Output = anyhow::Result<Vec<GroupMember>>> + Send;
    fn get_robot_uin_range(&self) -> impl Future<Output = anyhow::Result<Vec<(i64, i64)>>> + Send;
    fn add_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn remove_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl SystemServiceExt for ServiceContext {
    async fn heart_beat(&self) -> anyhow::Result<()> {
        alive::heart_beat(self).await
    }

    async fn sso_heartbeat(&self) -> anyhow::Result<Duration> {
        sso_heartbeat::sso_heartbeat(self).await
    }

    async fn get_highway_ticket(&self) -> anyhow::Result<HighwaySessionResp> {
        highway_session::get_highway_ticket(self).await
    }

    async fn fetch_friends(&self) -> anyhow::Result<(Vec<Friend>, Vec<FriendCategory>)> {
        fetch_friend::fetch_friends(self).await
    }

    async fn fetch_groups(&self) -> anyhow::Result<Vec<Group>> {
        fetch_group::fetch_groups(self).await
    }

    async fn fetch_members(&self, group: i64) -> anyhow::Result<Vec<GroupMember>> {
        fetch_member::fetch_members(self, group).await
    }

    async fn get_robot_uin_range(&self) -> anyhow::Result<Vec<(i64, i64)>> {
        get_robot_uin_range::get_robot_uin_range(self).await
    }

    async fn add_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> anyhow::Result<()> {
        group_reaction::add_group_reaction(self, group, seq, reaction).await
    }

    async fn remove_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> anyhow::Result<()> {
        group_reaction::remove_group_reaction(self, group, seq, reaction).await
    }
}

/// High-level system & social query operations on [`Bot`].
pub trait SystemBotExt {
    fn fetch_friends(
        &self,
    ) -> impl Future<Output = anyhow::Result<(Vec<Friend>, Vec<FriendCategory>)>> + Send;
    fn fetch_groups(&self) -> impl Future<Output = anyhow::Result<Vec<Group>>> + Send;
    fn fetch_members(
        &self,
        group: i64,
    ) -> impl Future<Output = anyhow::Result<Vec<GroupMember>>> + Send;
    fn get_robot_uin_range(&self) -> impl Future<Output = anyhow::Result<Vec<(i64, i64)>>> + Send;
    fn add_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn remove_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl SystemBotExt for Bot {
    async fn fetch_friends(&self) -> anyhow::Result<(Vec<Friend>, Vec<FriendCategory>)> {
        self.service().fetch_friends().await
    }

    async fn fetch_groups(&self) -> anyhow::Result<Vec<Group>> {
        self.service().fetch_groups().await
    }

    async fn fetch_members(&self, group: i64) -> anyhow::Result<Vec<GroupMember>> {
        self.service().fetch_members(group).await
    }

    async fn get_robot_uin_range(&self) -> anyhow::Result<Vec<(i64, i64)>> {
        self.service().get_robot_uin_range().await
    }

    async fn add_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> anyhow::Result<()> {
        self.service()
            .add_group_reaction(group, seq, reaction)
            .await
    }

    async fn remove_group_reaction(
        &self,
        group: i64,
        seq: u64,
        reaction: Reaction,
    ) -> anyhow::Result<()> {
        self.service()
            .remove_group_reaction(group, seq, reaction)
            .await
    }
}
