use std::time::Duration;

use bytes::Bytes;
use jiff::Timestamp;
use koura_macros::command;
use koura_proto::system::v2::{SilenceState, SsoHeartBeatRequest, SsoHeartBeatResponse};
use prost::Message;

use crate::{
    common::{AppInfo, Protocol, Session},
    service::{EncryptType, Metadata, RequestType, ServiceContext, ServiceRequest},
};

pub(crate) const DEFAULT_SSO_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(270);
const MIN_SSO_HEARTBEAT_SECS: u64 = 30;
const MAX_SSO_HEARTBEAT_SECS: u64 = 600;

#[command("trpc.qq_new_tech.status_svc.StatusService.SsoHeartBeat")]
pub(crate) struct SsoHeartBeatEventReq;
pub(crate) struct SsoHeartBeatEventResp {
    pub(crate) interval: u64,
}

impl ServiceRequest for SsoHeartBeatEventReq {
    type Response = SsoHeartBeatEventResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::all(),
    };

    fn encode(_req: Self, app_info: &AppInfo, _session: &Session) -> anyhow::Result<Bytes> {
        match app_info.protocol {
            protocol if Protocol::PC.contains(protocol) => Ok(SsoHeartBeatRequest {
                r#type: Some(1),
                ..Default::default()
            }
            .encode_to_vec()
            .into()),
            protocol if Protocol::ANDROID.contains(protocol) => Ok(SsoHeartBeatRequest {
                r#type: Some(1),
                time: Some(Timestamp::now().as_millisecond() as u64),
                local_silence: Some(SilenceState {
                    local_silence: Some(1),
                }),
                ..Default::default()
            }
            .encode_to_vec()
            .into()),
            _ => {
                unimplemented!()
            }
        }
    }

    fn decode(
        data: Bytes,
        _app_info: &AppInfo,
        _session: &Session,
    ) -> anyhow::Result<Self::Response> {
        let resp = SsoHeartBeatResponse::decode(data)?;
        Ok(SsoHeartBeatEventResp {
            interval: resp.interval.unwrap_or_default(),
        })
    }
}

impl ServiceContext {
    pub async fn sso_heartbeat(&self) -> anyhow::Result<Duration> {
        let resp = self.send_request(SsoHeartBeatEventReq).await?;
        let interval = if resp.interval == 0 {
            DEFAULT_SSO_HEARTBEAT_INTERVAL
        } else {
            Duration::from_secs(
                resp.interval
                    .clamp(MIN_SSO_HEARTBEAT_SECS, MAX_SSO_HEARTBEAT_SECS),
            )
        };
        Ok(interval)
    }
}
