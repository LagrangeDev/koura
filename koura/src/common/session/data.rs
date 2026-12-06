use ahash::AHashMap;
use bytes::Bytes;
use md5::{Digest, Md5};
use rand::{
    RngExt,
    distr::{Distribution, StandardUniform},
};
use serde::{Deserialize, Serialize};

use crate::common::SsoAuth;

const SESSION_MAGIC: [u8; 4] = *b"KRSN";
const SESSION_VERSION: u16 = 1;
const MAGIC_LEN: usize = SESSION_MAGIC.len();
const VERSION_LEN: usize = 2;
const CHECKSUM_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC_LEN + VERSION_LEN + CHECKSUM_LEN;

/// Persistent device identity fields bound to a [`SessionData`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceInfo {
    pub guid: [u8; 16],
    pub android_id: String,
    pub qimei: String,
    pub device_name: String,
}

impl DeviceInfo {
    pub fn random() -> Self {
        rand::random()
    }
}

impl Distribution<DeviceInfo> for StandardUniform {
    fn sample<R: RngExt + ?Sized>(&self, rng: &mut R) -> DeviceInfo {
        let android_id: [u8; 8] = rng.random();
        DeviceInfo {
            guid: rng.random(),
            android_id: hex::encode(android_id),
            qimei: String::new(),
            device_name: format!("Lagrange-{:06X}", rng.random::<u32>()),
        }
    }
}

/// Persistent account profile information populated after login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountInfo {
    pub uin: i64,
    pub uid: String,
    pub age: u8,
    pub gender: u8,
    pub name: String,
}

/// Persistent wtlogin credentials and session tickets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WLoginSigs {
    pub(crate) a2: Bytes,
    pub(crate) a2_key: [u8; 16],
    pub(crate) d2: Bytes,
    pub(crate) d2_key: [u8; 16],
    pub(crate) a1: Bytes,
    pub(crate) a1_key: [u8; 16],
    pub(crate) no_pic_sig: Bytes,
    pub(crate) tgtgt_key: [u8; 16],
    pub(crate) ksid: Bytes,
    pub(crate) super_key: Bytes,
    pub(crate) st_key: [u8; 16],
    pub(crate) st_web: Bytes,
    pub(crate) st: Bytes,
    pub(crate) wt_session_ticket: Bytes,
    pub(crate) wt_session_ticket_key: [u8; 16],
    pub(crate) random_key: [u8; 16],
    pub(crate) s_key: Bytes,
    pub(crate) ps_key: AHashMap<String, String>,
}

/// Pure, value-semantics snapshot of persistent session state.
///
/// Contains only serializable device, account, and wtlogin credential data — no runtime locks,
/// no ephemeral login handshake state, and no direct I/O coupling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionData {
    pub device: DeviceInfo,
    pub account: AccountInfo,
    pub(crate) sigs: WLoginSigs,
}

impl SessionData {
    pub fn new() -> Self {
        rand::random()
    }

    pub fn uin(&self) -> i64 {
        self.account.uin
    }

    pub fn uid(&self) -> &str {
        &self.account.uid
    }

    pub fn can_fast_login(&self) -> bool {
        !self.sigs.a2.is_empty() && !self.sigs.d2.is_empty()
    }

    pub fn to_sso_auth(&self) -> SsoAuth {
        SsoAuth {
            uin: self.account.uin,
            uid: self.account.uid.clone(),
            guid: self.device.guid,
            a2: self.sigs.a2.clone(),
            d2: self.sigs.d2.clone(),
            d2_key: self.sigs.d2_key,
        }
    }

    /// Clears account profile and login credentials while preserving device identity.
    pub fn clear_credentials(&mut self) {
        self.account = AccountInfo::default();
        self.sigs = WLoginSigs::default();
    }

    /// Encodes this snapshot into a versioned, checksummed binary format using named MessagePack
    /// fields so future schema changes remain forward/backward compatible.
    ///
    /// Wire layout: `MAGIC (4B: "KRSN") || VERSION (2B BE) || MD5 (16B) || named-msgpack payload`.
    pub fn encode_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let payload = rmp_serde::to_vec_named(self)?;
        let version_bytes = SESSION_VERSION.to_be_bytes();

        let mut hasher = Md5::new();
        hasher.update(SESSION_MAGIC);
        hasher.update(version_bytes);
        hasher.update(&payload);
        let checksum: [u8; CHECKSUM_LEN] = hasher.finalize().into();

        let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
        out.extend_from_slice(&SESSION_MAGIC);
        out.extend_from_slice(&version_bytes);
        out.extend_from_slice(&checksum);
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Decodes a [`SessionData`] snapshot produced by [`SessionData::encode_bytes`].
    pub fn decode_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        if bytes.len() < HEADER_LEN {
            anyhow::bail!("invalid session data: truncated header");
        }

        let magic = &bytes[..MAGIC_LEN];
        if magic != SESSION_MAGIC {
            anyhow::bail!(
                "invalid session data: unrecognized magic header (legacy session format is not supported)"
            );
        }

        let version_bytes = &bytes[MAGIC_LEN..MAGIC_LEN + VERSION_LEN];
        let version = u16::from_be_bytes([version_bytes[0], version_bytes[1]]);
        if version != SESSION_VERSION {
            anyhow::bail!(
                "unsupported session data version: {version} (expected {SESSION_VERSION})"
            );
        }

        let expected_checksum = &bytes[MAGIC_LEN + VERSION_LEN..HEADER_LEN];
        let payload = &bytes[HEADER_LEN..];

        let mut hasher = Md5::new();
        hasher.update(magic);
        hasher.update(version_bytes);
        hasher.update(payload);
        let actual_checksum = hasher.finalize();
        if expected_checksum != actual_checksum.as_slice() {
            anyhow::bail!("invalid session data: checksum mismatch");
        }

        let data = rmp_serde::from_slice::<Self>(payload)?;
        Ok(data)
    }
}

impl Distribution<SessionData> for StandardUniform {
    fn sample<R: RngExt + ?Sized>(&self, rng: &mut R) -> SessionData {
        SessionData {
            device: rng.random(),
            account: AccountInfo::default(),
            sigs: WLoginSigs::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_and_value_clone() {
        let mut data = SessionData::new();
        data.account.uin = 123456789;
        data.account.uid = "u_test_uid".to_string();
        data.account.name = "Tester".to_string();
        data.sigs.a2 = Bytes::from_static(b"a2-token");
        data.sigs.d2 = Bytes::from_static(b"d2-token");
        data.sigs.d2_key = [7u8; 16];
        data.sigs
            .ps_key
            .insert("qun.qq.com".to_string(), "pskey_val".to_string());

        let mut cloned = data.clone();
        cloned.account.uin = 999;
        cloned.sigs.a2 = Bytes::from_static(b"mutated");
        assert_eq!(data.account.uin, 123456789);
        assert_eq!(data.sigs.a2, Bytes::from_static(b"a2-token"));

        let encoded = data.encode_bytes().expect("encode should succeed");
        let decoded = SessionData::decode_bytes(&encoded).expect("decode should succeed");
        assert_eq!(decoded, data);
        assert!(decoded.can_fast_login());

        let auth = decoded.to_sso_auth();
        assert_eq!(auth.uin, 123456789);
        assert_eq!(auth.uid, "u_test_uid");
        assert_eq!(auth.guid, data.device.guid);
        assert_eq!(auth.a2, Bytes::from_static(b"a2-token"));
        assert_eq!(auth.d2, Bytes::from_static(b"d2-token"));
        assert_eq!(auth.d2_key, [7u8; 16]);
    }

    #[test]
    fn decode_rejects_bad_magic_version_and_checksum() {
        let data = SessionData::new();
        let encoded = data.encode_bytes().unwrap();

        // Bad magic
        let mut bad_magic = encoded.clone();
        bad_magic[0] ^= 0xFF;
        assert!(SessionData::decode_bytes(&bad_magic).is_err());

        // Unsupported version (checksum recomputed or mismatched — version checked first)
        let mut bad_version = encoded.clone();
        bad_version[4] = 0;
        bad_version[5] = 99;
        let err = SessionData::decode_bytes(&bad_version).unwrap_err();
        assert!(err.to_string().contains("unsupported session data version"));

        // Tampered payload
        let mut tampered = encoded.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        let err = SessionData::decode_bytes(&tampered).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));

        // Truncated
        assert!(SessionData::decode_bytes(&encoded[..10]).is_err());
    }

    #[test]
    fn named_msgpack_tolerates_missing_and_extra_fields() {
        #[derive(Serialize)]
        struct PartialSession {
            device: PartialDevice,
            extra_future_field: String,
        }

        #[derive(Serialize)]
        struct PartialDevice {
            guid: [u8; 16],
        }

        let partial = PartialSession {
            device: PartialDevice { guid: [0xAB; 16] },
            extra_future_field: "ignored".to_string(),
        };
        let payload = rmp_serde::to_vec_named(&partial).unwrap();
        let version_bytes = SESSION_VERSION.to_be_bytes();
        let mut hasher = Md5::new();
        hasher.update(SESSION_MAGIC);
        hasher.update(version_bytes);
        hasher.update(&payload);
        let checksum: [u8; CHECKSUM_LEN] = hasher.finalize().into();

        let mut raw = Vec::new();
        raw.extend_from_slice(&SESSION_MAGIC);
        raw.extend_from_slice(&version_bytes);
        raw.extend_from_slice(&checksum);
        raw.extend_from_slice(&payload);

        let decoded = SessionData::decode_bytes(&raw).expect("schema evolution should succeed");
        assert_eq!(decoded.device.guid, [0xAB; 16]);
        assert_eq!(decoded.account.uin, 0);
        assert!(!decoded.can_fast_login());
    }
}
