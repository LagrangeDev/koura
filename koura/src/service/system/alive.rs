use bytes::Bytes;
use koura_macros::command;

use crate::{
    common::Protocol,
    service::{EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest},
};

#[command("Heartbeat.Alive")]
struct AliveEventReq;
struct AliveEventResp;

impl ServiceRequest for AliveEventReq {
    type Response = AliveEventResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::None,
        request_type: RequestType::Simple,
        support_protocols: Protocol::all(),
    };

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(Bytes::from_static(&[0x00, 0x00, 0x00, 0x04]))
    }

    fn decode(_data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        Ok(AliveEventResp {})
    }
}

pub(super) async fn heart_beat(ctx: &ServiceContext) -> anyhow::Result<()> {
    let _resp = ctx.send_request(AliveEventReq).await?;
    Ok(())
}
