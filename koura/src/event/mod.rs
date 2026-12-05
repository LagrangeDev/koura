pub use bus::EventBus;
pub(crate) use context::EventContext;
pub use kick::KickEvent;
pub use login::{SessionExpired, SessionUpdated};
pub use message::{GroupMessageEvent, PrivateMessageEvent};
pub use push::{PushContext, PushHandler, PushRouter};
pub use status::{BotOffline, BotOnline, OfflineReason};

mod bus;
mod context;
mod kick;
mod login;
mod message;
mod push;
mod status;

pub trait Event: Clone + Send + Sync + 'static {
    const NAME: &'static str;
}
