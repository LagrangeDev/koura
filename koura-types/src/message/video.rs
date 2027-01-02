use std::fmt::{Display, Formatter};

use bytes::Bytes;

/// 视频消息
#[derive(Debug, Clone, Default)]
pub struct Video {
    pub name: String,
    pub file_uuid: String,
    pub md5: [u8; 16],
    pub sha1: [u8; 20],
    pub width: u32,
    pub height: u32,
    pub duration: u32,

    /// `MsgInfo`
    pub opaque: Option<Bytes>,
}

impl Display for Video {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[视频]")
    }
}
