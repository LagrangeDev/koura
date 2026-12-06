use bytes::Bytes;
use koura_proto::common::v2::{SsoReserveFields, SsoSecureInfo};
use koura_types::{AppInfo, Protocol};
use prost::Message;
use thiserror::Error;

use crate::{
    SsoAuth,
    service::{EncryptType, Metadata, RequestType},
    utils::{
        binary::{Prefix, Reader, ReaderError, Writer},
        compress::{CompressError, zlib_uncompress},
        crypto::tea,
    },
};

const EMPTY_D2KEY: [u8; 16] = [0; 16];

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("{0}")]
    CompressError(#[from] CompressError),
    #[error("{0}")]
    ReaderError(#[from] ReaderError),
    #[error("unknown auth flag: {0}")]
    UnknownAuthFlag(u8),
    #[error("unknown data flag: {0}")]
    UnknownDataFlag(u32),
}

#[derive(Debug, Default, Clone)]
pub struct SsoPacket {
    pub command: String,
    pub data: Bytes,
    pub sequence: i32,
    pub ret_code: i32,
    pub extra: String,
}

impl SsoPacket {
    pub(crate) fn encode(
        &self,
        metadata: &Metadata,
        app_info: &AppInfo,
        auth: &SsoAuth,
        sso_secure_info: Option<SsoSecureInfo>,
    ) -> Bytes {
        match metadata.request_type {
            RequestType::D2Auth => {
                self.build_protocol_12(metadata.encrypt_type, app_info, auth, sso_secure_info)
            }
            RequestType::Simple => {
                self.build_protocol_13(metadata.encrypt_type, app_info, auth, sso_secure_info)
            }
        }
    }

    pub(crate) fn build_protocol_12(
        &self,
        encrypt_type: EncryptType,
        app_info: &AppInfo,
        auth: &SsoAuth,
        sso_secure_info: Option<SsoSecureInfo>,
    ) -> Bytes {
        let reserved = build_sso_reserved_field(app_info, auth, sso_secure_info);
        let reserved_len = reserved.encoded_len();

        let mut uin_buf = [0u8; 20];
        let uin_bytes = format_i64(auth.uin, &mut uin_buf);

        let mut guid_hex = [0u8; 32];
        hex::encode_to_slice(auth.guid, &mut guid_hex)
            .expect("16-byte guid always encodes to 32 hex bytes");

        // Inner SSO frame:
        // [head_len: u32 (includes self)]
        //   sequence(4) + sub_app_id(4) + locale(4) + fixed(12)
        //   + a2(4 + len) + command(4 + len) + msg_cookie(4)
        //   + guid_hex(4 + 32) + ks_id(4) + current_version(2 + len)
        //   + reserved(4 + reserved_len)
        // [body_len: u32 (includes self)] + data
        let head_len = 4
            + 4
            + 4
            + 4
            + 12
            + (4 + auth.a2.len())
            + (4 + self.command.len())
            + 4
            + (4 + guid_hex.len())
            + 4
            + (2 + app_info.current_version.len())
            + (4 + reserved_len);
        let plain_len = head_len + 4 + self.data.len();

        let d2_slice = if encrypt_type == EncryptType::D2 {
            auth.d2.as_ref()
        } else {
            &[]
        };
        // Outer Protocol 12 header:
        // protocol(4) + encrypt_type(1) + d2(4 + d2_slice.len()) + dummy(1) + uin(4 + uin.len())
        let outer_len = 4 + 1 + (4 + d2_slice.len()) + 1 + (4 + uin_bytes.len());
        let payload_len = encrypted_payload_len(encrypt_type, plain_len);

        let mut writer = Writer::with_capacity(outer_len + payload_len);
        writer
            .write_u32(RequestType::D2Auth as u32)
            .write_u8(encrypt_type as u8)
            .write_bytes_with_prefix(Prefix::U32, true, d2_slice)
            .write_u8(0)
            .write_bytes_with_prefix(Prefix::U32, true, uin_bytes);

        write_encrypted_frame(&mut writer, encrypt_type, auth, plain_len, |w| {
            w.write_with_prefix(Prefix::U32, true, |w| {
                w.write_u32(self.sequence as u32)
                    .write_u32(app_info.sub_app_id as u32)
                    .write_u32(2052)
                    .write_bytes([
                        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                    ])
                    .write_bytes_with_prefix(Prefix::U32, true, auth.a2.as_ref())
                    .write_str_with_prefix(Prefix::U32, true, self.command.as_str())
                    .write_u32(4)
                    .write_bytes_with_prefix(Prefix::U32, true, guid_hex)
                    .write_u32(4)
                    .write_str_with_prefix(Prefix::U16, true, app_info.current_version.as_str())
                    .write_prost_with_prefix(Prefix::U32, true, &reserved);
            });
            w.write_bytes_with_prefix(Prefix::U32, true, self.data.as_ref());
        });

        debug_assert_eq!(writer.len(), outer_len + payload_len);
        writer.into_bytes()
    }

    pub(crate) fn build_protocol_13(
        &self,
        encrypt_type: EncryptType,
        app_info: &AppInfo,
        auth: &SsoAuth,
        sso_secure_info: Option<SsoSecureInfo>,
    ) -> Bytes {
        let reserved = build_sso_reserved_field(app_info, auth, sso_secure_info);
        let reserved_len = reserved.encoded_len();

        let mut uin_buf = [0u8; 20];
        let uin_bytes = format_i64(auth.uin, &mut uin_buf);

        // Inner SSO frame:
        // [head_len: u32 (includes self)]
        //   command(4 + len) + msg_cookie(4) + reserved(4 + reserved_len)
        // [body_len: u32 (includes self)] + data
        let head_len = 4 + (4 + self.command.len()) + 4 + (4 + reserved_len);
        let plain_len = head_len + 4 + self.data.len();

        // Outer Protocol 13 header:
        // protocol(4) + encrypt_type(1) + sequence(4) + dummy(1) + uin(4 + uin.len())
        let outer_len = 4 + 1 + 4 + 1 + (4 + uin_bytes.len());
        let payload_len = encrypted_payload_len(encrypt_type, plain_len);

        let mut writer = Writer::with_capacity(outer_len + payload_len);
        writer
            .write_u32(RequestType::Simple as u32)
            .write_u8(encrypt_type as u8)
            .write_u32(self.sequence as u32)
            .write_u8(0)
            .write_bytes_with_prefix(Prefix::U32, true, uin_bytes);

        write_encrypted_frame(&mut writer, encrypt_type, auth, plain_len, |w| {
            w.write_with_prefix(Prefix::U32, true, |w| {
                w.write_str_with_prefix(Prefix::U32, true, self.command.as_str())
                    .write_u32(4)
                    .write_prost_with_prefix(Prefix::U32, true, &reserved);
            });
            w.write_bytes_with_prefix(Prefix::U32, true, self.data.as_ref());
        });

        debug_assert_eq!(writer.len(), outer_len + payload_len);
        writer.into_bytes()
    }

    pub(crate) fn decode(data: Bytes, auth: &SsoAuth) -> Result<SsoPacket, DecodeError> {
        let mut reader = Reader::new(data);
        let _protocol = reader.read_u32()?;
        let auth_flag = reader.read_u8()?;
        let _dummy = reader.read_u8()?;
        let _uin = reader.read_string_with_prefix(Prefix::U32, true)?;

        let encrypted = reader.bytes();

        let decrypted = match EncryptType::from_repr(auth_flag) {
            Some(EncryptType::None) => encrypted,
            Some(EncryptType::Empty) => tea::decrypt(encrypted, &EMPTY_D2KEY),
            Some(EncryptType::D2) => tea::decrypt(encrypted, &auth.d2_key),
            None => {
                return Err(DecodeError::UnknownAuthFlag(auth_flag));
            }
        };

        let mut sso_reader = Reader::new(decrypted);
        let head = sso_reader.read_bytes_with_prefix(Prefix::U32, true)?;
        let body = sso_reader.read_bytes_with_prefix(Prefix::U32, true)?;

        let mut head_reader = Reader::new(head);
        let sequence = head_reader.read_i32()?;
        let ret_code = head_reader.read_i32()?;
        let extra = head_reader.read_string_with_prefix(Prefix::U32, true)?;
        let command = head_reader.read_string_with_prefix(Prefix::U32, true)?;
        let _msg_cookie = head_reader.read_bytes_with_prefix(Prefix::U32, true)?;
        let data_flag = head_reader.read_u32()?;
        let _reserved = head_reader.read_bytes_with_prefix(Prefix::U32, true)?;

        let data = match data_flag {
            0 | 4 => body,
            1 => zlib_uncompress(body)?,
            _ => return Err(DecodeError::UnknownDataFlag(data_flag)),
        };

        Ok(SsoPacket {
            command,
            data,
            sequence,
            ret_code,
            extra,
        })
    }
}

#[inline]
fn encrypted_payload_len(encrypt_type: EncryptType, plain_len: usize) -> usize {
    match encrypt_type {
        EncryptType::None => plain_len,
        EncryptType::D2 | EncryptType::Empty => tea::get_cipher_length(plain_len),
    }
}

fn write_encrypted_frame<F>(
    writer: &mut Writer,
    encrypt_type: EncryptType,
    auth: &SsoAuth,
    plain_len: usize,
    write_frame: F,
) where
    F: FnOnce(&mut Writer),
{
    let key = match encrypt_type {
        EncryptType::None => {
            let plain_start = writer.len();
            write_frame(writer);
            assert_eq!(writer.len() - plain_start, plain_len);
            return;
        }
        EncryptType::D2 => &auth.d2_key,
        EncryptType::Empty => &EMPTY_D2KEY,
    };

    let fill = tea::get_fill_length(plain_len);
    let cipher_start = writer.len();
    writer.write_zeros(fill);
    let plain_start = writer.len();
    write_frame(writer);
    assert_eq!(writer.len() - plain_start, plain_len);
    writer.write_zeros(7);

    tea::encrypt_prepared_in_place(&mut writer.as_mut()[cipher_start..], plain_len, key)
        .expect("prepared buffer matches tea ciphertext length");
}

fn build_sso_reserved_field(
    app_info: &AppInfo,
    auth: &SsoAuth,
    sso_secure_info: Option<SsoSecureInfo>,
) -> SsoReserveFields {
    let mut reserved = SsoReserveFields {
        trace_parent: Some(generate_trace_parent()),
        uid: Some(auth.uid.clone()),
        sec_info: sso_secure_info,
        ..Default::default()
    };

    if app_info.protocol.intersects(Protocol::ANDROID) {
        reserved.msg_type = Some(32);
        reserved.nt_core_version = Some(100);
    }

    reserved
}

#[inline]
fn format_i64(value: i64, buf: &mut [u8; 20]) -> &[u8] {
    let mut n = value.unsigned_abs();
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if value < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    &buf[i..]
}

#[inline]
fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
}

pub(crate) fn generate_trace_parent() -> String {
    let mut ids = [0u8; 24];

    loop {
        rand::fill(&mut ids);
        if ids[..16].iter().any(|&b| b != 0) && ids[16..].iter().any(|&b| b != 0) {
            break;
        }
    }

    let mut out = String::with_capacity(55);

    out.push_str("01-");
    push_hex(&mut out, &ids[..16]);
    out.push('-');
    push_hex(&mut out, &ids[16..]);
    out.push_str("-01");

    out
}

#[cfg(test)]
mod tests {
    use koura_types::{Sig, WtLoginSdkInfo};

    use super::*;

    fn test_app_info(protocol: Protocol) -> AppInfo {
        AppInfo {
            os: String::new(),
            vendor_os: String::new(),
            kernel: String::new(),
            current_version: "3.2.15-30366".into(),
            pt_version: String::new(),
            sso_version: 19,
            package_name: String::new(),
            apk_signature_md5: Bytes::new(),
            sdk_info: WtLoginSdkInfo {
                sdk_build_time: 0,
                sdk_version: String::new(),
                misc_bitmap: 0,
                sub_sigmap: 0,
                main_sigmap: Sig::empty(),
            },
            app_id: 1600001615,
            sub_app_id: 537258424,
            qua: String::new(),
            app_client_version: 30366,
            protocol,
        }
    }

    fn test_auth() -> SsoAuth {
        SsoAuth {
            uin: 123456789,
            uid: "u_test_uid".into(),
            guid: [
                0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
                0x32, 0x10,
            ],
            a2: Bytes::from_static(b"a2-token"),
            d2: Bytes::from_static(b"d2-token-bytes"),
            d2_key: [0x11; 16],
        }
    }

    fn test_packet() -> SsoPacket {
        SsoPacket {
            command: "OidbSvcTrpcTcp.0x1234_1".into(),
            data: Bytes::from_static(b"hello-sso-payload"),
            sequence: 42,
            ..Default::default()
        }
    }

    fn unpack_inner(encrypt_type: EncryptType, cipher: Bytes, auth: &SsoAuth) -> (Bytes, Bytes) {
        let plain = match encrypt_type {
            EncryptType::None => cipher,
            EncryptType::Empty => tea::decrypt(cipher, &EMPTY_D2KEY),
            EncryptType::D2 => tea::decrypt(cipher, &auth.d2_key),
        };
        let mut inner = Reader::new(plain);
        let head = inner.read_bytes_with_prefix(Prefix::U32, true).unwrap();
        let body = inner.read_bytes_with_prefix(Prefix::U32, true).unwrap();
        assert_eq!(inner.remain(), 0);
        (head, body)
    }

    #[test]
    fn protocol_12_encodes_wire_format() {
        let pkt = test_packet();
        let auth = test_auth();
        let sec_info = Some(SsoSecureInfo {
            sec_sign: Some(Bytes::from_static(b"sig")),
            sec_token: Some(Bytes::from_static(b"tok")),
            sec_extra: None,
        });

        for (encrypt_type, protocol) in [
            (EncryptType::D2, Protocol::ANDROID_PHONE),
            (EncryptType::None, Protocol::LINUX),
        ] {
            let app_info = test_app_info(protocol);
            let metadata = Metadata {
                encrypt_type,
                request_type: RequestType::D2Auth,
                support_protocols: Protocol::all(),
            };
            let mut outer = Reader::new(pkt.encode(&metadata, &app_info, &auth, sec_info.clone()));

            assert_eq!(outer.read_u32().unwrap(), 12);
            assert_eq!(outer.read_u8().unwrap(), encrypt_type as u8);
            let d2 = outer.read_bytes_with_prefix(Prefix::U32, true).unwrap();
            assert_eq!(
                d2.as_ref(),
                if encrypt_type == EncryptType::D2 {
                    auth.d2.as_ref()
                } else {
                    &[]
                }
            );
            assert_eq!(outer.read_u8().unwrap(), 0);
            assert_eq!(
                outer.read_string_with_prefix(Prefix::U32, true).unwrap(),
                auth.uin.to_string()
            );

            let (head, body) = unpack_inner(encrypt_type, outer.bytes(), &auth);
            assert_eq!(body, pkt.data);

            let mut hr = Reader::new(head);
            assert_eq!(hr.read_u32().unwrap(), pkt.sequence as u32);
            assert_eq!(hr.read_u32().unwrap(), app_info.sub_app_id as u32);
            assert_eq!(hr.read_u32().unwrap(), 2052);
            assert_eq!(
                hr.read_bytes(12).unwrap().as_ref(),
                &[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            );
            assert_eq!(
                hr.read_bytes_with_prefix(Prefix::U32, true).unwrap(),
                auth.a2
            );
            assert_eq!(
                hr.read_string_with_prefix(Prefix::U32, true).unwrap(),
                pkt.command
            );
            assert_eq!(hr.read_u32().unwrap(), 4);
            assert_eq!(
                hr.read_string_with_prefix(Prefix::U32, true).unwrap(),
                hex::encode(auth.guid)
            );
            assert_eq!(hr.read_u32().unwrap(), 4);
            assert_eq!(
                hr.read_string_with_prefix(Prefix::U16, true).unwrap(),
                app_info.current_version
            );
            let reserved =
                SsoReserveFields::decode(hr.read_bytes_with_prefix(Prefix::U32, true).unwrap())
                    .unwrap();
            assert_eq!(hr.remain(), 0);
            assert_eq!(reserved.uid.as_deref(), Some(auth.uid.as_str()));
            assert_eq!(reserved.sec_info, sec_info);
            assert_eq!(
                reserved.msg_type,
                protocol.intersects(Protocol::ANDROID).then_some(32)
            );
            assert_eq!(
                reserved.nt_core_version,
                protocol.intersects(Protocol::ANDROID).then_some(100)
            );
        }
    }

    #[test]
    fn protocol_13_encodes_wire_format() {
        let pkt = test_packet();
        let auth = test_auth();
        let app_info = test_app_info(Protocol::LINUX);

        for encrypt_type in [EncryptType::Empty, EncryptType::None] {
            let metadata = Metadata {
                encrypt_type,
                request_type: RequestType::Simple,
                support_protocols: Protocol::all(),
            };
            let mut outer = Reader::new(pkt.encode(&metadata, &app_info, &auth, None));

            assert_eq!(outer.read_u32().unwrap(), 13);
            assert_eq!(outer.read_u8().unwrap(), encrypt_type as u8);
            assert_eq!(outer.read_u32().unwrap(), pkt.sequence as u32);
            assert_eq!(outer.read_u8().unwrap(), 0);
            assert_eq!(
                outer.read_string_with_prefix(Prefix::U32, true).unwrap(),
                auth.uin.to_string()
            );

            let (head, body) = unpack_inner(encrypt_type, outer.bytes(), &auth);
            assert_eq!(body, pkt.data);

            let mut hr = Reader::new(head);
            assert_eq!(
                hr.read_string_with_prefix(Prefix::U32, true).unwrap(),
                pkt.command
            );
            assert_eq!(hr.read_u32().unwrap(), 4);
            let reserved =
                SsoReserveFields::decode(hr.read_bytes_with_prefix(Prefix::U32, true).unwrap())
                    .unwrap();
            assert_eq!(hr.remain(), 0);
            assert_eq!(reserved.uid.as_deref(), Some(auth.uid.as_str()));
        }
    }
}
