mod kick;
mod login;
mod message;
mod status;

pub use kick::KickEvent;
pub use login::SessionExpired;
pub use message::{GroupMessageEvent, PrivateMessageEvent};
pub use status::{BotOffline, BotOnline, OfflineReason};

pub trait Event: Clone + Send + Sync + 'static {
    const NAME: &'static str;
}
