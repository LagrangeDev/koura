use bytes::Bytes;

/// Minimal 6-field SSO authentication snapshot required by the transport and packet layers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SsoAuth {
    pub uin: i64,
    pub uid: String,
    pub guid: [u8; 16],
    pub a2: Bytes,
    pub d2: Bytes,
    pub d2_key: [u8; 16],
}
