use std::fmt::Display;

use bytes::Bytes;

/// 语音消息
#[derive(Debug, Clone, Default)]
pub struct Voice {
    pub summary: String,
    pub md5: [u8; 16],
    pub sha1: [u8; 20],
    pub duration: u32,
    /// `MsgInfo`
    pub opaque: Option<Bytes>,
}

impl Display for Voice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[语音]")
    }
}
