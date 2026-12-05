use std::collections::HashMap;

use bytes::Bytes;
use koura_macros::command;
use koura_proto::system::v2::{
    CurAppState, DeviceInfo, NormalConfig, OnlineBusinessInfo, RegisterInfo, SsoC2cMsgCookie,
    SsoC2cSyncInfo, SsoInfoSyncRequest, SsoSyncInfoResponse,
};
use prost::Message;

use crate::{
    common::{Bot, Protocol},
    event::BotOnline,
    service::{
        EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest,
        login::require_session,
    },
};

pub(crate) enum RegisterError {
    Transport(anyhow::Error),
    Rejected(String),
}

#[command("trpc.msg.register_proxy.RegisterProxy.SsoInfoSync")]
pub(crate) struct InfoSyncReq {
    pub(crate) device_name: String,
}

pub(crate) struct InfoSyncResponse {
    pub(crate) message: String,
}

impl ServiceRequest for InfoSyncReq {
    type Response = InfoSyncResponse;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::all(),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        // todo support android
        let pkt = SsoInfoSyncRequest {
            sync_flag: Some(735),
            req_random: Some(rand::random()),
            cur_active_status: Some(2),
            group_last_msg_time: Some(0),
            c2_c_sync_info: Some(SsoC2cSyncInfo {
                c2_c_msg_cookie: Some(SsoC2cMsgCookie {
                    c2_c_last_msg_time: Some(0),
                }),
                c2_c_last_msg_time: Some(0),
                last_c2_c_msg_cookie: Some(SsoC2cMsgCookie {
                    c2_c_last_msg_time: Some(0),
                }),
            }),
            normal_config: Some(NormalConfig {
                int_cfg: HashMap::new(),
            }),
            register_info: Some(RegisterInfo {
                guid: Some(hex::encode_upper(env.auth.guid.as_slice())),
                kick_pc: Some(0),
                build_ver: Some(env.app_info.current_version.clone()),
                is_first_register_proxy_online: Some(1),
                locale_id: Some(2052),
                device_info: Some(DeviceInfo {
                    dev_name: Some(self.device_name),
                    dev_type: Some(env.app_info.kernel.clone()),
                    os_ver: Some("".to_string()),
                    brand: Some("".to_string()),
                    vendor_os_name: Some(env.app_info.vendor_os.clone()),
                }),
                set_mute: Some(0),
                register_vendor_type: Some(6),
                reg_type: Some(0),
                business_info: Some(OnlineBusinessInfo {
                    notify_switch: Some(1),
                    bind_uin_notify_switch: Some(1),
                }),
                battery_status: Some(0),
                field12: Some(1),
            }),
            unknown: HashMap::from_iter([(0, 2)]),
            app_state: Some(CurAppState {
                is_delay_request: Some(0),
                app_status: Some(0),
                silence_status: Some(0),
            }),
        };
        Ok(Bytes::from(pkt.encode_to_vec()))
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = SsoSyncInfoResponse::decode(data)?;
        let msg = resp
            .register_response
            .unwrap_or_default()
            .msg
            .unwrap_or_default();
        Ok(InfoSyncResponse { message: msg })
    }
}

pub(super) async fn register(ctx: &ServiceContext) -> anyhow::Result<InfoSyncResponse> {
    let device_name = require_session(ctx)?.device_name.clone();
    ctx.send_request(InfoSyncReq { device_name }).await
}

impl Bot {
    pub(crate) async fn try_online(&self) -> Result<(), RegisterError> {
        let resp = register(&self.service)
            .await
            .map_err(RegisterError::Transport)?;

        if resp.message == "register success" {
            if self.is_shutting_down() {
                return Err(RegisterError::Rejected(
                    "bot shutdown during register".to_string(),
                ));
            }
            self.set_online(
                true,
                #[cfg(feature = "opentelemetry")]
                Some(resp.message),
            );
            self.start_sso_heartbeat();
            self.emit(BotOnline);
            Ok(())
        } else {
            Err(RegisterError::Rejected(resp.message))
        }
    }

    pub async fn online(&self) -> anyhow::Result<()> {
        match self.try_online().await {
            Ok(()) => {
                self.set_desired_online(true);
                Ok(())
            }
            Err(RegisterError::Transport(err)) => Err(err),
            Err(RegisterError::Rejected(msg)) => {
                self.set_desired_online(false);
                Err(anyhow::anyhow!("online failed: {msg}"))
            }
        }
    }
}
