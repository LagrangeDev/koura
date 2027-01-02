pub mod appinfo;
pub mod device;
pub mod entity;
pub mod event;
pub mod message;

pub use appinfo::{AppInfo, Protocol, ProtocolSet, Sig, WtLoginSdkInfo};
pub use device::DeviceInfo;
pub use entity::{
    Friend, FriendCategory, Gender, Group, GroupMember, GroupPermission, Scene, Stranger, Target,
};
pub use enumset::{self, EnumSet, enum_set};
pub use event::{
    BotOffline, BotOnline, Event, GroupMessageEvent, KickEvent, OfflineReason, PrivateMessageEvent,
    SessionExpired,
};
pub use internment;
pub use jiff::Timestamp;
pub use message::{
    At, AtType, BotMessage, Element, Image, ImageFormat, MessageChain, QFace, Roshambo, SuperFace,
    Text, Video, Voice,
};

pub type InternedStr = internment::ArcIntern<String>;
