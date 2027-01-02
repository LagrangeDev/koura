mod context;
pub mod oidb;
mod sso_packet;

use std::{fmt::Debug, future::Future, marker::PhantomData};

use async_trait::async_trait;
use bytes::Bytes;
pub use context::ServiceContext;
use koura_types::{AppInfo, DeviceInfo, Protocol, ProtocolSet};
pub use oidb::{OidbCommandMarker, OidbError, OidbService, OidbServiceRequest};
pub use sso_packet::{DecodeError, SsoPacket};
use strum::FromRepr;
use thiserror::Error;

pub use crate::utils::marker::CommandMarker;
use crate::{Extensions, SsoAuth};

#[derive(Debug, Clone, Copy)]
pub struct PacketEnv<'a> {
    pub app_info: &'a AppInfo,
    pub device_info: &'a DeviceInfo,
    pub auth: &'a SsoAuth,
    pub extensions: &'a Extensions,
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
    pub supported: ProtocolSet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub encrypt_type: EncryptType,
    pub request_type: RequestType,
    pub support_protocols: ProtocolSet,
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

pub trait Service<Req: Send + 'static>: CommandMarker + 'static {
    type Response: Send + 'static;
    const METADATA: Metadata;

    fn encode(req: Req, env: &PacketEnv<'_>) -> anyhow::Result<Bytes>;
    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response>;
}

pub trait DispatchRequest: Sized + Send + 'static {
    type Response: Send + 'static;

    fn dispatch<'a>(
        self,
        ctx: &'a ServiceContext,
    ) -> impl Future<Output = anyhow::Result<Self::Response>> + Send + 'a;
}

pub trait ServiceRequest: CommandMarker + Send + 'static {
    type Response: Send + 'static;
    const METADATA: Metadata;

    fn encode(self, env: &PacketEnv<'_>) -> anyhow::Result<Bytes>;
    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response>;
}

struct DirectService<T>(PhantomData<fn(T)>);

impl<T: CommandMarker> CommandMarker for DirectService<T> {
    const COMMAND: &'static str = T::COMMAND;
}

impl<T: ServiceRequest> Service<T> for DirectService<T> {
    type Response = T::Response;
    const METADATA: Metadata = T::METADATA;

    fn encode(req: T, env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        req.encode(env)
    }

    fn decode(data: Bytes, env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        T::decode(data, env)
    }
}

impl<T: ServiceRequest> DispatchRequest for T {
    type Response = T::Response;

    fn dispatch<'a>(
        self,
        ctx: &'a ServiceContext,
    ) -> impl Future<Output = anyhow::Result<Self::Response>> + Send + 'a {
        ctx.send_with::<DirectService<T>, T>(self)
    }
}

#[doc(hidden)]
pub mod __private {
    pub use anyhow;
    pub use koura_types::{
        ProtocolSet,
        enumset::{enum_set_intersection, enum_set_union},
    };
}

#[async_trait]
pub trait ServiceAction: Send + 'static {
    type Output: Send + 'static;

    async fn execute(self, ctx: &ServiceContext) -> anyhow::Result<Self::Output>;
}
