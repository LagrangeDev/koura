use bytes::Bytes;
use koura_proto::service::v2::Oidb;
use koura_types::ProtocolSet;
use prost::Message;
use thiserror::Error;

use crate::{
    service::{EncryptType, Metadata, PacketEnv, RequestType, Service, ServiceRequest},
    utils::marker::CommandMarker,
};

#[derive(Debug, Error)]
#[error("oidb error (code: {code}): {message}")]
pub struct OidbError {
    pub code: u32,
    pub message: String,
}

pub fn encode(command: u32, service: u32, account_type: u32, req: Bytes) -> Bytes {
    let oidb = Oidb {
        command: Some(command),
        service_type: Some(service),
        body: Some(req),
        account_type: Some(account_type),
        ..Default::default()
    };
    oidb.encode_to_vec().into()
}

pub fn decode(data: Bytes) -> anyhow::Result<Bytes> {
    let oidb = Oidb::decode(data)?;
    if oidb.result.unwrap_or_default() != 0 {
        anyhow::bail!(OidbError {
            code: oidb.result.unwrap_or_default(),
            message: oidb.error_message.unwrap_or_default(),
        })
    };
    Ok(oidb.body.unwrap_or_default())
}

pub trait OidbCommandMarker: CommandMarker {
    const COMMAND: u32;
    const SERVICE: u32;
    const ACCOUNT_TYPE: u32 = 0;
}

pub trait OidbService<Req: Send + 'static>: OidbCommandMarker + 'static {
    type Response: Send + 'static;
    const ENCRYPT_TYPE: EncryptType = EncryptType::D2;
    const REQUEST_TYPE: RequestType = RequestType::D2Auth;
    const SUPPORT_PROTOCOLS: ProtocolSet;

    fn encode(req: Req, env: &PacketEnv<'_>) -> anyhow::Result<Bytes>;
    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response>;
}

impl<Req: Send + 'static, S: OidbService<Req>> Service<Req> for S {
    type Response = S::Response;
    const METADATA: Metadata = Metadata {
        encrypt_type: S::ENCRYPT_TYPE,
        request_type: S::REQUEST_TYPE,
        support_protocols: S::SUPPORT_PROTOCOLS,
    };

    fn encode(req: Req, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let oidb_data = S::encode(req, env)?;
        let data = encode(
            <S as OidbCommandMarker>::COMMAND,
            S::SERVICE,
            S::ACCOUNT_TYPE,
            oidb_data,
        );
        Ok(data)
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let oidb_data = decode(data)?;
        S::decode(oidb_data, env)
    }
}

pub trait OidbServiceRequest: OidbCommandMarker + Send + 'static {
    type Response: Send + 'static;
    const ENCRYPT_TYPE: EncryptType = EncryptType::D2;
    const REQUEST_TYPE: RequestType = RequestType::D2Auth;
    const SUPPORT_PROTOCOLS: ProtocolSet;

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes>;
    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response>;
}

impl<T: OidbServiceRequest> ServiceRequest for T {
    type Response = T::Response;
    const METADATA: Metadata = Metadata {
        encrypt_type: T::ENCRYPT_TYPE,
        request_type: T::REQUEST_TYPE,
        support_protocols: T::SUPPORT_PROTOCOLS,
    };

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        let oidb_data = T::encode(self, env)?;
        let data = encode(
            <T as OidbCommandMarker>::COMMAND,
            T::SERVICE,
            T::ACCOUNT_TYPE,
            oidb_data,
        );
        Ok(data)
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let oidb_data = decode(data)?;
        T::decode(oidb_data, env)
    }
}
