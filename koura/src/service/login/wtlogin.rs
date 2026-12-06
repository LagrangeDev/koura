use ahash::AHashMap;
use bytes::Bytes;
use koura_macros::command;
use koura_proto::system::v2::ThirdPartyLoginResponse;
use prost::Message;
use strum::FromRepr;

use crate::{
    common::{Bot, Protocol},
    plugin::session::require_bot_session_manager,
    service::{
        EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest,
        login::require_session_manager_from_ext,
        packet::{tlv::decode_tlv, wt_login},
    },
    utils::{
        binary::{Prefix, Reader},
        crypto::tea,
    },
};

#[derive(Debug, Clone, Copy, Eq, PartialEq, FromRepr)]
#[repr(u8)]
pub enum LoginState {
    Success = 0,
    CaptchaVerify = 2,
    SmsRequired = 160,
    DeviceLock = 204,
    DeviceLockViaSmsNewArea = 239,
    PreventByIncorrectPassword = 1,
    PreventByReceiveIssue = 3,
    PreventByTokenExpired = 15,
    PreventByAccountBanned = 40,
    PreventByOperationTimeout = 155,
    PreventBySmsSentFailed = 162,
    PreventByIncorrectSmsCode = 163,
    PreventByLoginDenied = 167,
    PreventByOutdatedVersion = 235,
    PreventByHighRiskOfEnvironment = 237,
    Unknown = 240,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) enum LoginReqKind {
    Qrcode,
    Tgtgt { password: String },
    Captcha { ticket: String },
    FetchSmsCode,
    SubmitSmsCode { code: String },
}

#[command("wtlogin.login")]
#[derive(Debug, Clone)]
pub(crate) struct LoginReq {
    pub(crate) kind: LoginReqKind,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct LoginResp {
    pub(crate) ret_code: u8,
    pub(crate) state: LoginState,
    pub(crate) tlvs: AHashMap<u16, Bytes>,
}

impl ServiceRequest for LoginReq {
    type Response = LoginResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::Empty,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::all(),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        let ecdh = manager.login_state().p256();
        let data = match (self.kind, env.app_info.protocol) {
            (LoginReqKind::Qrcode, protocol) if Protocol::PC.contains(protocol) => {
                wt_login::build_oicq_09(env.app_info, &snapshot, ecdh)
            }
            (LoginReqKind::Tgtgt { password }, protocol)
                if Protocol::ANDROID.contains(protocol) =>
            {
                wt_login::build_oicq_09_android(
                    password.as_str(),
                    &[],
                    &[],
                    env.app_info,
                    &snapshot,
                    ecdh,
                )
            }
            (LoginReqKind::Captcha { ticket }, protocol)
                if Protocol::ANDROID.contains(protocol) =>
            {
                let flow = manager.login_state().flow_snapshot();
                wt_login::build_oicq_02_android(
                    ticket.as_str(),
                    &[],
                    &[],
                    env.app_info,
                    &snapshot,
                    &flow,
                    ecdh,
                )
            }
            _ => unimplemented!(),
        };
        Ok(data)
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let manager = require_session_manager_from_ext(env.extensions)?;
        let snapshot = manager.snapshot();
        let (cmd, data) = wt_login::parse(data, &snapshot.sigs, manager.login_state().p256())?;
        if cmd != 0x810 {
            anyhow::bail!("unexpected command in login response")
        }

        let mut reader = Reader::new(data);
        let _ = reader.read_u16()?; // internal cmd
        let state = reader.read_u8()?;
        let mut tlvs = decode_tlv(&mut reader)?;

        match state {
            0 => {
                if let Some(tgtgt) = tlvs.get(&0x119).cloned() {
                    let decrypted = tea::decrypt(tgtgt, &snapshot.sigs.tgtgt_key);
                    let mut tlv_reader = Reader::new(decrypted);
                    let tlv119s = decode_tlv(&mut tlv_reader)?;
                    for (k, v) in tlv119s {
                        tlvs.insert(k, v);
                    }
                }
            }
            _ => {
                if let Some(error_tlv) = tlvs.get(&0x146).cloned() {
                    let mut err_reader = Reader::new(error_tlv);
                    let _ = err_reader.read_u32()?;
                    let title = err_reader.read_string_with_prefix(Prefix::U16, false)?;
                    let message = err_reader.read_string_with_prefix(Prefix::U16, false)?;
                    anyhow::bail!("login failed: [0x{:02x}]{}:{}", state, title, message);
                } else {
                    anyhow::bail!("login failed: unknown error")
                }
            }
        }

        Ok(LoginResp {
            ret_code: state,
            state: LoginState::from_repr(state)
                .ok_or_else(|| anyhow::anyhow!("unexpected state in login response"))?,
            tlvs,
        })
    }
}

pub(super) async fn qrcode_login(ctx: &ServiceContext) -> anyhow::Result<LoginResp> {
    ctx.send_request(LoginReq {
        kind: LoginReqKind::Qrcode,
    })
    .await
}

pub(super) async fn bot_qrcode_login(bot: &Bot) -> anyhow::Result<()> {
    let manager = require_bot_session_manager(bot)?;
    let mut resp = qrcode_login(bot.service()).await?;

    let bot_info_data = resp.tlvs.remove(&0x11A);
    let login_resp_data = resp.tlvs.remove(&0x543);

    manager.commit(bot, |data| {
        if let Some(raw) = bot_info_data {
            let mut reader = Reader::new(raw);
            let _face_id = reader.read_u16()?;
            data.account.age = reader.read_u8()?;
            data.account.gender = reader.read_u8()?;
            data.account.name = reader.read_string_with_prefix(Prefix::U8, false)?;
        }
        if let Some(raw) = login_resp_data {
            let login_resp = ThirdPartyLoginResponse::decode(raw)?;
            data.account.uid = login_resp
                .common_info
                .unwrap_or_default()
                .rsp_nt
                .unwrap_or_default()
                .uid
                .unwrap_or_default()
                .to_owned();
        }

        let sigs = &mut data.sigs;
        for (code, value) in resp.tlvs {
            match code {
                0x103 => sigs.st_web = value,
                0x143 => sigs.d2 = value,
                0x108 => sigs.ksid = value,
                0x10A => sigs.a2 = value,
                0x10C => sigs.a1_key = value.as_ref().try_into()?,
                0x10D => sigs.a2_key = value.as_ref().try_into()?,
                0x10E => sigs.st_key = value.as_ref().try_into()?,
                0x114 => sigs.st = value,
                0x120 => sigs.s_key = value,
                0x133 => sigs.wt_session_ticket = value,
                0x134 => sigs.wt_session_ticket_key = value.as_ref().try_into()?,
                0x305 => sigs.d2_key = value.as_ref().try_into()?,
                0x106 => sigs.a1 = value,
                0x16A => sigs.no_pic_sig = value,
                0x16D => sigs.super_key = value,
                0x512 => {
                    let mut reader = Reader::new(value);
                    let domain_count = reader.read_i16()?;
                    for _ in 0..domain_count {
                        let domain = reader.read_string_with_prefix(Prefix::U16, false)?;
                        let key = reader.read_string_with_prefix(Prefix::U16, false)?;
                        let _pt4_token = reader.read_string_with_prefix(Prefix::U16, false)?;
                        sigs.ps_key.insert(domain, key);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    })?;

    Ok(())
}
