use std::{fmt::Debug, net::SocketAddr};

use async_trait::async_trait;
use bytes::{BufMut, Bytes, BytesMut};

/// Metadata describing a single Highway frame transmission target.
#[derive(Debug, Clone)]
pub struct HighwayUploadTarget {
    pub server: SocketAddr,
    pub uin: i64,
    pub command_id: u32,
    pub sequence: u32,
    pub attempt: usize,
}

/// Unframed Highway payload consisting of protobuf header bytes and chunk body bytes.
///
/// Keeping `head` and `body` separate lets HTTP transports encode into a single buffer
/// via [`HighwayFrame::encode`], while streaming transports (e.g. QUIC) can write header
/// and body chunks without extra copies.
#[derive(Debug, Clone)]
pub struct HighwayFrame {
    pub head: Bytes,
    pub body: Bytes,
}

impl HighwayFrame {
    pub fn encoded_len(&self) -> usize {
        1 + 4 + 4 + self.head.len() + self.body.len() + 1
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.encoded_len());
        buf.put_u8(0x28);
        buf.put_u32(self.head.len() as u32);
        buf.put_u32(self.body.len() as u32);
        buf.put_slice(&self.head);
        buf.put_slice(&self.body);
        buf.put_u8(0x29);
        buf.freeze()
    }
}

/// Error returned by a [`HighwayTransport`] implementation.
#[derive(Debug, thiserror::Error)]
pub enum HighwayTransportError {
    /// Transient transport error (connection failure, timeout, HTTP 5xx, etc.).
    /// `HighwayClient` will failover to the next server and retry.
    #[error("retryable highway transport error: {0}")]
    Retryable(#[source] anyhow::Error),

    /// Non-retryable transport error (e.g. malformed request or HTTP 4xx).
    #[error("fatal highway transport error: {0}")]
    Fatal(#[source] anyhow::Error),
}

impl HighwayTransportError {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Retryable(_))
    }
}

/// Pluggable wire transport for Highway frame uploads (HTTP, QUIC, fallback, etc.).
///
/// Server discovery (`0x6ff_501`), ticket single-flight refresh, chunking, and Highway
/// framing remain centralized in [`crate::highway::HighwayClient`].
#[async_trait]
pub trait HighwayTransport: Debug + Send + Sync + 'static {
    fn name(&self) -> &'static str;

    async fn send_frame(
        &self,
        target: &HighwayUploadTarget,
        frame: HighwayFrame,
    ) -> Result<Bytes, HighwayTransportError>;
}
