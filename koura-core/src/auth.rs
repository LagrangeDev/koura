use bytes::Bytes;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SsoAuth {
    pub uin: i64,
    pub uid: String,
    pub guid: [u8; 16],
    pub a2: Bytes,
    pub d2: Bytes,
    pub d2_key: [u8; 16],
}
