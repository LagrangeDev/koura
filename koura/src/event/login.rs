use std::sync::Arc;

use crate::{common::SessionData, event::Event};

/// Emitted whenever persistent [`SessionData`] is updated with a new immutable snapshot.
#[derive(Debug, Clone)]
pub struct SessionUpdated {
    pub session: Arc<SessionData>,
}

impl Event for SessionUpdated {
    const NAME: &'static str = "session_updated";
}
