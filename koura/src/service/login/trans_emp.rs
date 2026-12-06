use bytes::Bytes;
use koura_macros::command;
use koura_proto::login::v2::QrExtInfo;
use prost::Message;
use strum::FromRepr;

use crate::{
    common::Protocol,
    service::{
        EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest,
        login::{require_session_manager, require_session_manager_from_ext},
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
    type Response = TransEmpResp12;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::from_bits_retain(
            Protocol::PC.bits() | Protocol::ANDROID_PHONE.bits(),
        ),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        Ok(build_trans_emp_12(
            self.qr_sig.as_ref(),
            env.app_info,
            &snapshot,
            manager.login_state().p256(),
        ))
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        let (_, wtlogin_data) = parse(data, &snapshot.sigs, manager.login_state().p256())?;
        let (command, trans_emp_data) = parse_code2d_packet(wtlogin_data, &snapshot.sigs.st_key)?;

        let mut reader = Reader::new(trans_emp_data);
        let _ = reader.read_u16()?; // dummy
        let _ = reader.read_u32()?; // appid
        let ret_code = reader.read_u8()?;

        if command != 0x12 {
            return Err(anyhow::anyhow!("command not 0x12"));
        }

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
}

#[command("wtlogin.trans_emp")]
#[derive(Debug, Clone)]
pub(crate) struct TransEmpReq31 {
    pub(crate) qrcode_size: u32,
    pub(crate) unusual_sig: Bytes,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct TransEmpResp31 {
    pub(crate) qr_sig: Bytes,
    pub(crate) url: String,
    pub(crate) image: Bytes,
}

impl ServiceRequest for TransEmpReq31 {
    type Response = TransEmpResp31;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::from_bits_retain(
            Protocol::PC.bits() | Protocol::ANDROID_PHONE.bits(),
        ),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        Ok(build_trans_emp_31(
            self.unusual_sig.as_ref(),
            self.qrcode_size,
            env.app_info,
            &snapshot,
            manager.login_state().p256(),
        ))
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        let (_, wtlogin_data) = parse(data, &snapshot.sigs, manager.login_state().p256())?;
        let (command, trans_emp_data) = parse_code2d_packet(wtlogin_data, &snapshot.sigs.st_key)?;

        let mut reader = Reader::new(trans_emp_data);
        let _ = reader.read_u16()?; // dummy
        let _ = reader.read_u32()?; // appid
        let _ = reader.read_u8()?; // ret code

        if command != 0x31 {
            return Err(anyhow::anyhow!("command not 0x31"));
        }

        let qr_sig = reader.read_bytes_with_prefix(Prefix::U16, false)?;
        let mut tlvs = decode_tlv(&mut reader)?;
        let url = QrExtInfo::decode(tlvs.remove(&0xD1).unwrap_or_default())?
            .qr_url
            .unwrap_or_default();

        let image = tlvs.remove(&0x17).unwrap_or_default();

        Ok(TransEmpResp31 { qr_sig, url, image })
    }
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
    let req = TransEmpReq31 {
        qrcode_size,
        unusual_sig: Bytes::default(),
    };
    let resp = ctx.send_request(req).await?;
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
    let manager = require_session_manager(ctx)?;
    let resp = ctx.send_request(TransEmpReq12 { qr_sig }).await?;

    let state = QrcodeState::from_repr(resp.state)
        .ok_or_else(|| anyhow::anyhow!("unknown state code {}", resp.state))?;
    if state == QrcodeState::Confirmed {
        manager.update(|data| {
            data.sigs.tgtgt_key = resp.tgtgkey;
            data.sigs.no_pic_sig = resp.no_pic_sig;
            data.sigs.a1 = resp.temp_passwd;
            data.account.uin = resp.uin;
            Ok(())
        })?;
    }
    Ok(state)
}
