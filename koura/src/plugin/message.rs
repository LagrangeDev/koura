use anyhow::Context;
use jiff::Timestamp;
use koura_proto::message::v2::{CommonMessage, MsgPush};
use prost::Message;
use strum::FromRepr;
use tracing::trace;

use crate::{
    common::entity::Scene,
    event::{GroupMessageEvent, PrivateMessageEvent, PushContext, PushHandler},
    message::decode_message,
    plugin::{Plugin, PluginBuilder, PluginValidateContext},
};

pub const MSG_PUSH_COMMAND: &str = "trpc.msg.olpush.OlPushService.MsgPush";

#[derive(Debug, Clone, Copy, Eq, PartialEq, FromRepr)]
#[repr(i32)]
pub enum PushEventType {
    GroupMemberIncreaseNotice = 33,
    GroupMemberDecreaseNotice = 34,
    GroupMessage = 82,
    GroupJoinNotification = 84,
    TempMessage = 141,
    PrivateMessage = 166,
    /// 私聊语音
    Event0xD0 = 208,
    Event0x20D = 525,
    Event0x210 = 528,
    Event0x2DC = 732,
}

struct MsgPushHandler;

impl PushHandler for MsgPushHandler {
    fn handle(&self, ctx: &PushContext<'_>) -> anyhow::Result<()> {
        trace!("push message, data: {}", hex::encode(&ctx.packet.data));
        let common_message = MsgPush::decode(ctx.packet.data.clone())?
            .common_message
            .ok_or_else(|| anyhow::anyhow!("push message empty"))?;

        let content_head = common_message.content_head.unwrap_or_default();
        let Some(event_type) = PushEventType::from_repr(content_head.r#type.unwrap_or_default())
        else {
            return Ok(());
        };

        match event_type {
            PushEventType::GroupMessage => {
                handle_group_message(common_message, ctx)
                    .context("failed to handle group message")?;
            }
            PushEventType::PrivateMessage | PushEventType::Event0xD0 => {
                handle_private_message(common_message, ctx)
                    .context("failed to handle private message")?;
            }
            PushEventType::TempMessage
            | PushEventType::GroupMemberIncreaseNotice
            | PushEventType::GroupMemberDecreaseNotice
            | PushEventType::GroupJoinNotification
            | PushEventType::Event0x20D
            | PushEventType::Event0x210
            | PushEventType::Event0x2DC => {}
        }

        Ok(())
    }
}

fn handle_group_message(common: CommonMessage, ctx: &PushContext<'_>) -> anyhow::Result<()> {
    let content_head = common.content_head.unwrap_or_default();
    let routing_head = common.routing_head.unwrap_or_default();
    let group = routing_head
        .group
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("group message missing routing_head.group"))?;

    let event = GroupMessageEvent {
        group_uin: group.group_code(),
        group_name: group.group_name().to_string(),
        member_uin: routing_head.from_uin(),
        member_card: group.group_card().to_string(),
        timestamp: Timestamp::from_second(content_head.time.unwrap_or_default()).unwrap_or_default(),
        message: decode_message(
            Scene::Group(group.group_code()),
            content_head,
            common.message_body.unwrap_or_default(),
        )
        .context("failed to decode group message")?,
    };
    ctx.emit(event);
    Ok(())
}

fn handle_private_message(common: CommonMessage, ctx: &PushContext<'_>) -> anyhow::Result<()> {
    let content_head = common.content_head.unwrap_or_default();
    let routing_head = common.routing_head.unwrap_or_default();

    let event = PrivateMessageEvent {
        uin: routing_head.from_uin(),
        uid: routing_head.from_uid().to_string(),
        timestamp: Timestamp::from_second(content_head.time.unwrap_or_default()).unwrap_or_default(),
        message: decode_message(
            Scene::Private(routing_head.from_uin(), routing_head.from_uid().to_string()),
            content_head,
            common.message_body.unwrap_or_default(),
        )
        .context("failed to decode private message")?,
    };
    ctx.emit(event);
    Ok(())
}

/// Built-in messaging plugin registering the `MsgPush` downlink push handler.
#[derive(Debug, Default, Clone, Copy)]
pub struct MessagePlugin;

impl Plugin for MessagePlugin {
    fn name(&self) -> &'static str {
        "koura.message"
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        app.push_router().register(MSG_PUSH_COMMAND, MsgPushHandler);
        Ok(())
    }

    fn validate(&self, ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
        if !ctx.push_router().contains(MSG_PUSH_COMMAND) {
            anyhow::bail!("MessagePlugin requires `{MSG_PUSH_COMMAND}` push route");
        }
        Ok(())
    }
}
