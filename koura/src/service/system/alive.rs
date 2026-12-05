use bytes::Bytes;
use koura_macros::command;

use crate::{
    common::{AppInfo, Protocol, Session},
    service::{EncryptType, Metadata, RequestType, ServiceContext, ServiceRequest},
};

pub(crate) const ALIVE_COMMAND: &str = "Heartbeat.Alive";
pub(crate) const ALIVE_PAYLOAD: &[u8] = &[0x00, 0x00, 0x00, 0x04];
pub(crate) const ALIVE_METADATA: Metadata = Metadata {
    encrypt_type: EncryptType::None,
    request_type: RequestType::Simple,
    support_protocols: Protocol::all(),
};

#[command("Heartbeat.Alive")]
struct AliveEventReq;
struct AliveEventResp;

impl ServiceRequest for AliveEventReq {
    type Response = AliveEventResp;
    const METADATA: Metadata = ALIVE_METADATA;

    fn encode(_req: Self, _app_info: &AppInfo, _session: &Session) -> anyhow::Result<Bytes> {
        Ok(Bytes::from_static(ALIVE_PAYLOAD))
    }

    fn decode(
        _data: Bytes,
        _app_info: &AppInfo,
        _session: &Session,
    ) -> anyhow::Result<Self::Response> {
        Ok(AliveEventResp {})
    }
}

impl ServiceContext {
    #[allow(dead_code)]
    pub(crate) async fn heart_beat(&self) -> anyhow::Result<()> {
        let _resp = self.send_request(AliveEventReq).await?;
        Ok(())
    }
}
