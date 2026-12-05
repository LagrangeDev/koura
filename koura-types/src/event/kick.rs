use crate::event::Event;

#[derive(Debug, Clone)]
pub struct KickEvent {
    pub title: String,
    pub info: String,
}

impl Event for KickEvent {
    const NAME: &'static str = "kick_nt";
}
