use byteorder::{BigEndian, ByteOrder};
use bytes::Bytes;
use jiff::Timestamp;
use thiserror::Error;

use crate::{
    common::{AppInfo, DeviceInfo},
    plugin::session::{SessionData, WLoginSigs},
    service::packet::tlv::{Tlv, TlvQrCode},
    utils::{
        binary::{Prefix, Reader, ReaderError, Writer},
        crypto::{
            ecdh::{EcdhClient, EcdhError},
            tea,
        },
    },
};

#[derive(Error, Debug)]
pub enum ParseError {
    #[error("packet too short")]
    PacketTooShort,
    #[error("invalid packet header")]
    InvalidHeader,
    #[error("unknown encrypt type")]
    UnknownEncryptType,
    #[error("ecdh error: {0}")]
    Ecdh(#[from] EcdhError),
    #[error("reader error: {0}")]
    ReaderError(#[from] ReaderError),
}

#[allow(unused)]
#[repr(u8)]
#[derive(Debug, Clone)]
pub(crate) enum EncryptMethod {
    St = 0x45,
    Ecdh = 0x07,
    EcdhSt = 0x87,
}

/// fetch qrcode
pub(crate) fn build_trans_emp_31(
    unusual_sig: &[u8],
    qrcode_size: u32,
    app_info: &AppInfo,
    device_info: &DeviceInfo,
    session: &SessionData,
    ecdh: &EcdhClient,
) -> Bytes {
    let mut writer = Writer::with_capacity(1000);
    writer
        .write_u16(0)
        .write_u32(app_info.app_id as u32)
        .write_u64(0) // uin
        .write_bytes([]) // TGT
        .write_u8(0)
        .write_bytes_with_prefix(Prefix::U16, false, []);
    let mut tlvs = TlvQrCode::new(app_info, device_info);
    if !unusual_sig.is_empty() {
        tlvs.tlv11(unusual_sig);
    }
    tlvs.tlv16()
        .tlv1b(qrcode_size)
        .tlv1d()
        .tlv33()
        .tlv35()
        .tlv66()
        .tlvd1();
    writer.write_bytes(tlvs.pack());
    let body = writer.into_bytes();

    build_code2d_packet(
        0x31,
        body,
        EncryptMethod::EcdhSt,
        false,
        false,
        app_info,
        session,
        ecdh,
    )
}

/// poll qrcode
pub(crate) fn build_trans_emp_12(
    qr_sig: &[u8],
    app_info: &AppInfo,
    session: &SessionData,
    ecdh: &EcdhClient,
) -> Bytes {
    let mut writer = Writer::with_capacity(300);
    writer
        .write_u16(0)
        .write_u32(app_info.app_id as u32)
        .write_bytes_with_prefix(Prefix::U16, false, qr_sig)
        .write_u64(0) // uin
        .write_bytes([]) // tgt
        .write_u8(0)
        .write_bytes_with_prefix(Prefix::U16, false, [])
        .write_u16(0); // tlv count=0
    let body = writer.into_bytes();
    build_code2d_packet(
        0x12,
        body,
        EncryptMethod::EcdhSt,
        false,
        false,
        app_info,
        session,
        ecdh,
    )
}

/// login packet
pub(crate) fn build_oicq_09(
    app_info: &AppInfo,
    device_info: &DeviceInfo,
    session: &SessionData,
    ecdh: &EcdhClient,
) -> Bytes {
    let mut tlvs = Tlv::new(0x09, app_info, device_info, session);
    tlvs.tlv106_encrypted_a1()
        .tlv144()
        .tlv116()
        .tlv142()
        .tlv145()
        .tlv018()
        .tlv141()
        .tlv177()
        .tlv191(0)
        .tlv100()
        .tlv107()
        .tlv318()
        .tlv16a()
        .tlv166()
        .tlv521();

    build_packet(
        0x810,
        tlvs.pack(),
        EncryptMethod::EcdhSt,
        false,
        app_info,
        session,
        ecdh,
    )
}

pub(crate) fn build_encrypt_head(
    w: &mut Writer,
    use_wt_session: bool,
    sigs: &WLoginSigs,
    ecdh: &EcdhClient,
) {
    if use_wt_session {
        w.write_bytes_with_prefix(Prefix::U16, false, sigs.wt_session_ticket.as_ref());
    } else {
        w.write_u8(0x02)
            .write_u8(1)
            .write_bytes(sigs.random_key.as_slice())
            .write_i16(305)
            .write_i16(1)
            .write_bytes_with_prefix(Prefix::U16, false, ecdh.public_key_bytes());
    };
}

pub(crate) fn build_packet(
    command: i16,
    payload: Bytes,
    encrypt_method: EncryptMethod,
    use_wt_session: bool,
    app_info: &AppInfo,
    session: &SessionData,
    ecdh: &EcdhClient,
) -> Bytes {
    let wlogin_sigs = &session.sigs;
    let key = match encrypt_method {
        EncryptMethod::St => {
            if use_wt_session {
                wlogin_sigs.wt_session_ticket_key
            } else {
                wlogin_sigs.random_key
            }
        }
        EncryptMethod::Ecdh | EncryptMethod::EcdhSt => ecdh.share_key_hash(),
    };
    let cipher = tea::encrypt(payload, &key);

    let mut writer = Writer::with_capacity(cipher.len() + 80);
    writer
        .write_u8(2)
        .write_with_prefix_add(Prefix::U16, true, 1, |w| {
            w.write_u16(8001) //version
                .write_i16(command)
                .write_i16(0)
                .write_u32(session.uin() as u32)
                .write_u8(3)
                .write_u8(encrypt_method as u8)
                .write_u8(0)
                .write_i32(2)
                .write_i32(app_info.app_client_version as i32)
                .write_i32(0);
            build_encrypt_head(w, use_wt_session, wlogin_sigs, ecdh);
            w.write_bytes(cipher).write_u8(3);
        });
    writer.into_bytes()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_code2d_packet(
    command: i16,
    tlv: Bytes,
    encrypt_method: EncryptMethod,
    encrypt: bool,
    use_wt_session: bool,
    app_info: &AppInfo,
    session: &SessionData,
    ecdh: &EcdhClient,
) -> Bytes {
    let wlogin_sigs = &session.sigs;
    let mut writer = Writer::with_capacity(tlv.len() + 80);
    writer
        .write_u32(Timestamp::now().as_second() as u32)
        .write_u8(2) // encryptMethod == EncryptMethod.EM_ST || encryptMethod == EncryptMethod.EM_ECDH_ST
        .write_with_prefix_add(Prefix::U16, true, 1, |w| {
            w.write_i16(command)
                .write_bytes([0u8; 21]) // skip 21 bytes
                .write_u8(3) // flag
                .write_u16(0) // close
                .write_u16(0x32) // Version Code: 50
                .write_u32(0) // trans_emp sequence
                .write_u64(session.uin() as u64)
                .write_bytes(tlv)
                .write_u8(3);
        });
    let req_body = writer.into_bytes();

    let req_span = if encrypt {
        tea::encrypt(req_body, &wlogin_sigs.st_key)
    } else {
        req_body
    };

    let mut writer = Writer::with_capacity(req_span.len() + 14);
    writer
        .write_u8(encrypt as u8)
        .write_u16(req_span.len() as u16)
        .write_u32(app_info.app_id as u32)
        .write_u32(0x72)
        .write_bytes_with_prefix(
            Prefix::U16,
            false,
            if encrypt {
                wlogin_sigs.st.as_ref()
            } else {
                &[]
            },
        )
        .write_bytes_with_prefix(Prefix::U8, false, []) // rollback
        .write_bytes(req_span);
    let body = writer.into_bytes();

    build_packet(
        0x812,
        body,
        encrypt_method,
        use_wt_session,
        app_info,
        session,
        ecdh,
    )
}

pub(crate) fn parse(
    data: Bytes,
    sigs: &WLoginSigs,
    ecdh: &EcdhClient,
) -> Result<(u16, Bytes), ParseError> {
    if data.len() < 20 {
        return Err(ParseError::PacketTooShort);
    };

    let mut reader = Reader::new(data);
    let header = reader.read_u8()?;
    if header != 2 {
        return Err(ParseError::InvalidHeader);
    }

    let _length = reader.read_u16()?;
    let _version = reader.read_u16()?;
    let command = reader.read_u16()?;
    let _sequence = reader.read_u16()?;
    let _uin = reader.read_u32()?;
    let _flag = reader.read_u8()?;
    let encrypt_type = reader.read_u8()?;
    let state = reader.read_u8()?;

    let encrypted = reader.read_bytes(reader.len() - 1)?;

    let decrypt_data = match encrypt_type {
        0 => {
            let key = if state == 180 {
                sigs.random_key
            } else {
                ecdh.share_key_hash()
            };
            tea::decrypt(encrypted, &key)
        }
        3 => {
            let key = sigs.wt_session_ticket_key;
            tea::decrypt(encrypted, &key)
        }
        4 => {
            let raw = tea::decrypt(&encrypted, &ecdh.share_key_hash());
            let mut raw_reader = Reader::new(raw);
            let public_key = raw_reader.read_bytes_with_prefix(Prefix::U16, false)?;
            let key = ecdh.compute_shared_secret_hash(public_key.as_ref())?;
            let encrypted = raw_reader.read_bytes(raw_reader.len())?;
            tea::decrypt(encrypted, &key)
        }
        _ => return Err(ParseError::UnknownEncryptType),
    };
    Ok((command, decrypt_data))
}

pub(crate) fn parse_code2d_packet(
    data: Bytes,
    st_key: &[u8; 16],
) -> Result<(u16, Bytes), ParseError> {
    if data.len() < 5 {
        return Err(ParseError::PacketTooShort);
    }

    let encrypt = data[1];
    let layer = BigEndian::read_u16(&data[2..]);

    let span = if encrypt == 0 {
        data.slice(5..5 + layer as usize)
    } else {
        tea::decrypt(data.slice(5..5 + layer as usize), st_key)
    };

    let mut reader = Reader::new(span);

    let _header = reader.read_u8()?;
    let _length = reader.read_u16()?;
    let command = reader.read_u16()?;
    reader.skip(21)?;
    let _flag = reader.read_u8()?;
    let _retry_time = reader.read_u16()?;
    let _version = reader.read_u16()?;
    let _sequence = reader.read_u32()?;
    let _uin = reader.read_u64()?;

    Ok((command, reader.bytes()))
}
