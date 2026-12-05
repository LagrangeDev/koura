use jiff::Timestamp;

use crate::{event::Event, message::BotMessage};

#[derive(Debug, Clone)]
pub struct GroupMessageEvent {
    pub group_uin: i64,
    pub group_name: String,
    pub member_uin: i64,
    /// 群名片
    pub member_card: String,
    pub timestamp: Timestamp,
    pub message: BotMessage,
}

impl Event for GroupMessageEvent {
    const NAME: &'static str = "group_message";
}

#[derive(Debug, Clone)]
pub struct PrivateMessageEvent {
    pub uin: i64,
    pub uid: String,
    pub timestamp: Timestamp,
    pub message: BotMessage,
}

impl Event for PrivateMessageEvent {
    const NAME: &'static str = "private_message";
}
