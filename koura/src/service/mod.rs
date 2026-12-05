mod context;
pub mod login;
pub mod message;
mod oidb;
pub mod packet;
pub mod system;

use std::fmt::Debug;

use async_trait::async_trait;
use bytes::Bytes;
pub use context::ServiceContext;
pub use login::LoginServiceExt;
pub use message::MessageServiceExt;
pub use oidb::{OidbCommandMarker, OidbError, OidbServiceRequest};
pub use packet::sso_packet::SsoPacket;
use strum::FromRepr;
pub use system::SystemServiceExt;
use thiserror::Error;

pub use crate::utils::marker::CommandMarker;
use crate::common::{AppInfo, Protocol, SsoAuth};

#[derive(Debug, Clone, Copy)]
pub struct PacketEnv<'a> {
    pub app_info: &'a AppInfo,
    pub auth: &'a SsoAuth,
}

#[derive(Debug, Error)]
#[error("sso error on {command} (ret_code: {ret_code}): {extra}")]
pub struct SsoError {
    pub command: String,
    pub ret_code: i32,
    pub extra: String,
}

#[derive(Debug, Error)]
#[error("command {command} does not support protocol {current:?} (supported: {supported:?})")]
pub struct UnsupportedProtocolError {
    pub command: &'static str,
    pub current: Protocol,
    pub supported: Protocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub encrypt_type: EncryptType,
    pub request_type: RequestType,
    pub support_protocols: Protocol,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, FromRepr)]
#[repr(u8)]
pub enum EncryptType {
    None = 0,
    D2 = 1,
    Empty = 2,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, FromRepr)]
#[repr(u8)]
pub enum RequestType {
    /// Protocol12
    D2Auth = 0x0C,
    /// Protocol13
    Simple = 0x0D,
}

pub trait ServiceRequest: CommandMarker + Send + 'static {
    type Response: Send + 'static;
    const METADATA: Metadata;

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes>;
    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response>;
}

#[async_trait]
pub trait ServiceAction: Send + 'static {
    type Output: Send + 'static;

    async fn execute(self, ctx: &ServiceContext) -> anyhow::Result<Self::Output>;
}
