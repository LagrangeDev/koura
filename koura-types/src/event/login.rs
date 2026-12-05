use crate::event::Event;

/// session 过期
#[derive(Debug, Clone)]
pub struct SessionExpired {
    pub msg: String,
}

impl Event for SessionExpired {
    const NAME: &'static str = "session_expired";
}
