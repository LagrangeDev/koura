use std::net::{Ipv4Addr, SocketAddr};

use ahash::AHashMap;
use bytes::Bytes;
use koura_macros::command;
use koura_proto::service::v2::{C501ReqBody, C501RspBody, SubCmd0x501ReqBody};
use prost::Message;

use crate::{
    common::Protocol,
    service::{EncryptType, Metadata, PacketEnv, RequestType, ServiceContext, ServiceRequest},
};

#[command("HttpConn.0x6ff_501")]
pub(crate) struct HighwaySessionReq;

#[derive(Debug, Clone)]
pub struct HighwaySessionResp {
    pub servers: AHashMap<u32, Vec<SocketAddr>>,
    pub sig_session: Bytes,
}

impl ServiceRequest for HighwaySessionReq {
    type Response = HighwaySessionResp;
    const METADATA: Metadata = Metadata {
        encrypt_type: EncryptType::D2,
        request_type: RequestType::D2Auth,
        support_protocols: Protocol::all(),
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(C501ReqBody {
            req_body: Some(SubCmd0x501ReqBody {
                uin: Some(0),
                idc_id: Some(0),
                appid: Some(16),
                login_sig_type: Some(0),
                login_sig_ticket: Some(env.auth.a2.clone()),
                request_flag: Some(3),
                service_types: [1, 5, 10, 21].to_vec(),
                field9: Some(2),
                field10: Some(9),
                field11: Some(8),
                version: Some("1.0.1".to_string()),
                ..Default::default()
            }),
        }
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = C501RspBody::decode(data)?;
        if let Some(body) = resp.rsp_body {
            let mut servers: AHashMap<u32, Vec<SocketAddr>> =
                AHashMap::with_capacity(body.addrs.len());
            for srv_addr in body.addrs {
                let mut addresses = Vec::with_capacity(srv_addr.addrs.len());
                for addr in srv_addr.addrs {
                    let ip = Ipv4Addr::from(addr.ip.unwrap_or_default().to_le_bytes());
                    let port = u16::try_from(addr.port.unwrap_or_default())
                        .map_err(|_| anyhow::anyhow!("invalid highway port: {:?}", addr.port))?;
                    addresses.push(SocketAddr::from((ip, port)));
                }
                servers.insert(srv_addr.service_type.unwrap_or_default(), addresses);
            }
            Ok(HighwaySessionResp {
                servers,
                sig_session: body.sig_session.unwrap_or_default(),
            })
        } else {
            Err(anyhow::anyhow!("body is empty"))
        }
    }
}

pub(crate) async fn get_highway_ticket(ctx: &ServiceContext) -> anyhow::Result<HighwaySessionResp> {
    ctx.send_request(HighwaySessionReq).await
}
