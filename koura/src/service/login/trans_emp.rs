use std::sync::Arc;

use bytes::Bytes;
use koura_macros::command;
use koura_proto::login::v2::QrExtInfo;
use prost::Message;
use strum::FromRepr;

use crate::{
    common::{Bot, Protocol, Session},
    service::{
        EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest,
        login::{LoginServiceExt, require_session},
        packet::{
            tlv::decode_tlv,
            wt_login::{build_trans_emp_12, build_trans_emp_31, parse, parse_code2d_packet},
        },
    },
    utils::binary::{Prefix, Reader},
};

#[derive(Debug, Clone, Copy, Eq, PartialEq, FromRepr)]
#[repr(u8)]
pub enum QrcodeState {
    Confirmed = 0,
    CodeExpired = 17,
    WaitingForScan = 48,
    WaitingConfirm = 53,
    Canceled = 54,
    Invalid = 144,
}

#[command("wtlogin.trans_emp")]
pub(crate) struct TransEmpReq12 {
    qr_sig: Bytes,
    session: Arc<Session>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TransEmpResp12 {
    pub(crate) state: u8,
    pub(crate) uin: i64,
    pub(crate) tgtgkey: [u8; 16],
    pub(crate) no_pic_sig: Bytes,
    pub(crate) temp_passwd: Bytes,
}

impl ServiceRequest for TransEmpReq12 {
    type Response = Bytes;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::from_bits_retain(
            Protocol::PC.bits() | Protocol::ANDROID_PHONE.bits(),
        ),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_trans_emp_12(
            self.qr_sig.as_ref(),
            env.app_info,
            &self.session,
        ))
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        Ok(data)
    }
}

fn parse_trans_emp_12(data: Bytes, session: &Session) -> anyhow::Result<TransEmpResp12> {
    let (_, wtlogin_data) = parse(data, session)?;
    let (command, trans_emp_data) = parse_code2d_packet(wtlogin_data, session)?;

    let mut reader = Reader::new(trans_emp_data);
    let _ = reader.read_u16()?; // dummy
    let _ = reader.read_u32()?; // appid
    let ret_code = reader.read_u8()?;

    if command != 0x12 {
        return Err(anyhow::anyhow!("command not 0x12"));
    };

    let resp = if ret_code != 0 {
        TransEmpResp12 {
            state: ret_code,
            uin: 0,
            tgtgkey: Default::default(),
            no_pic_sig: Default::default(),
            temp_passwd: Default::default(),
        }
    } else {
        let uin = reader.read_i64()?;
        let _ = reader.read_u32()?; // retry
        let mut tlvs = decode_tlv(&mut reader)?;
        TransEmpResp12 {
            state: ret_code,
            uin,
            tgtgkey: tlvs.remove(&0x1E).unwrap_or_default().as_ref().try_into()?,
            no_pic_sig: tlvs.remove(&0x19).unwrap_or_default(),
            temp_passwd: tlvs.remove(&0x18).unwrap_or_default(),
        }
    };
    Ok(resp)
}

#[command("wtlogin.trans_emp")]
#[derive(Debug, Clone)]
pub(crate) struct TransEmpReq31 {
    pub(crate) qrcode_size: u32,
    pub(crate) unusual_sig: Bytes,
    pub(crate) session: Arc<Session>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TransEmpResp31 {
    pub(crate) qr_sig: Bytes,
    pub(crate) url: String,
    pub(crate) image: Bytes,
}

impl ServiceRequest for TransEmpReq31 {
    type Response = Bytes;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::from_bits_retain(
            Protocol::PC.bits() | Protocol::ANDROID_PHONE.bits(),
        ),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_trans_emp_31(
            self.unusual_sig.as_ref(),
            self.qrcode_size,
            env.app_info,
            &self.session,
        ))
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        Ok(data)
    }
}

fn parse_trans_emp_31(data: Bytes, session: &Session) -> anyhow::Result<TransEmpResp31> {
    let (_, wtlogin_data) = parse(data, session)?;
    let (command, trans_emp_data) = parse_code2d_packet(wtlogin_data, session)?;

    let mut reader = Reader::new(trans_emp_data);
    let _ = reader.read_u16()?; // dummy
    let _ = reader.read_u32()?; // appid
    let _ = reader.read_u8()?; // ret code

    if command != 0x31 {
        return Err(anyhow::anyhow!("command not 0x31"));
    };

    let qr_sig = reader.read_bytes_with_prefix(Prefix::U16, false)?;
    let mut tlvs = decode_tlv(&mut reader)?;
    let url = QrExtInfo::decode(tlvs.remove(&0xD1).unwrap_or_default())?
        .qr_url
        .unwrap_or_default();

    let image = tlvs.remove(&0x17).unwrap_or_default();

    Ok(TransEmpResp31 { qr_sig, url, image })
}

pub struct QrCode {
    pub sig: Bytes,
    pub image: Bytes,
    pub url: String,
}

pub(super) async fn fetch_qrcode(
    ctx: &ServiceContext,
    qrcode_size: u32,
) -> anyhow::Result<QrCode> {
    let session = require_session(ctx)?.clone();
    let req = TransEmpReq31 {
        qrcode_size,
        unusual_sig: Bytes::default(),
        session: session.clone(),
    };
    let raw = ctx.send_request(req).await?;
    let resp = parse_trans_emp_31(raw, &session)?;
    Ok(QrCode {
        sig: resp.qr_sig,
        image: resp.image,
        url: resp.url,
    })
}

pub(super) async fn get_qrcode_result(
    ctx: &ServiceContext,
    qr_sig: Bytes,
) -> anyhow::Result<QrcodeState> {
    let session = require_session(ctx)?.clone();
    let req = TransEmpReq12 {
        qr_sig,
        session: session.clone(),
    };
    let raw = ctx.send_request(req).await?;
    let resp = parse_trans_emp_12(raw, &session)?;

    let state = QrcodeState::from_repr(resp.state)
        .ok_or_else(|| anyhow::anyhow!("unknown state code {}", resp.state))?;
    if state == QrcodeState::Confirmed {
        session.update_wlogin_sigs(|w| {
            w.tgtgt_key = resp.tgtgkey;
            w.no_pic_sig = resp.no_pic_sig.clone();
            w.a1 = resp.temp_passwd.clone();
            Ok(())
        })?;
        session.update_bot_info(|b| {
            b.uin = resp.uin;
            Ok(())
        })?;
    };
    Ok(state)
}

impl Bot {
    pub async fn fetch_qrcode(&self, qrcode_size: u32) -> anyhow::Result<QrCode> {
        self.service.fetch_qrcode(qrcode_size).await
    }

    pub async fn get_qrcode_result(&self, qr_sig: Bytes) -> anyhow::Result<QrcodeState> {
        self.service.get_qrcode_result(qr_sig).await
    }
}
