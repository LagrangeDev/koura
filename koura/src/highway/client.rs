use std::{
    io::SeekFrom,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::Context;
use arc_swap::ArcSwap;
use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use jiff::Timestamp;
use koura_proto::service::v2::{
    DataHighwayHead, LoginSigHead, ReqDataHighwayHead, RespDataHighwayHead, SegHead,
};
use md5::{Digest, Md5};
use prost::Message;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt},
    sync::Mutex,
};
use tracing::{debug, warn};

use crate::{
    highway::{
        HighwayFrame, HighwayTransport, HighwayTransportError, HighwayUploadTarget,
        HttpHighwayTransport,
    },
    service::{ServiceContext, SystemServiceExt},
    utils::binary::Reader,
};

/// Default chunk size (1 MiB).
pub const DEFAULT_BLOCK_SIZE: usize = 1024 * 1024;
pub const DEFAULT_MAX_UPLOAD_CONCURRENCY: usize = 5;
pub const DEFAULT_TICKET_TTL: Duration = Duration::from_secs(12 * 3600);
pub const DEFAULT_SERVICE_TYPE: u32 = 1;

#[derive(Debug, Clone)]
pub struct HighwayConfig {
    pub block_size: usize,
    pub max_concurrency: usize,
    pub ticket_ttl: Duration,
    pub service_type: u32,
}

impl Default for HighwayConfig {
    fn default() -> Self {
        Self {
            block_size: DEFAULT_BLOCK_SIZE,
            max_concurrency: DEFAULT_MAX_UPLOAD_CONCURRENCY,
            ticket_ttl: DEFAULT_TICKET_TTL,
            service_type: DEFAULT_SERVICE_TYPE,
        }
    }
}

#[derive(Debug, Clone)]
struct HighwaySessionSnapshot {
    sig_session: Bytes,
    servers: Arc<[SocketAddr]>,
    fetched_at: Timestamp,
}

impl HighwaySessionSnapshot {
    fn is_expired(&self, ttl: Duration) -> bool {
        let elapsed = Timestamp::now().duration_since(self.fetched_at);
        elapsed.is_negative() || elapsed.unsigned_abs() >= ttl
    }
}

struct Block {
    offset: usize,
    file_size: usize,
    md5: [u8; 16],
    file_md5: [u8; 16],
    data: Bytes,
}

/// Highway rich-media uploader with single-flight ticket refresh, multi-server failover,
/// and pluggable [`HighwayTransport`].
#[derive(Debug)]
pub struct HighwayClient {
    transport: Arc<dyn HighwayTransport>,
    config: HighwayConfig,
    sequence: AtomicU32,
    active_server: AtomicUsize,
    refresh_lock: Mutex<()>,
    session: ArcSwap<Option<HighwaySessionSnapshot>>,
}

impl Default for HighwayClient {
    fn default() -> Self {
        Self::new(HttpHighwayTransport::new(), HighwayConfig::default())
    }
}

impl HighwayClient {
    pub fn new(transport: impl HighwayTransport, config: HighwayConfig) -> Self {
        Self::from_arc(Arc::new(transport), config)
    }

    pub fn from_arc(transport: Arc<dyn HighwayTransport>, config: HighwayConfig) -> Self {
        Self {
            transport,
            config,
            sequence: AtomicU32::new(1),
            active_server: AtomicUsize::new(0),
            refresh_lock: Mutex::new(()),
            session: ArcSwap::default(),
        }
    }

    pub fn block_size(&self) -> usize {
        self.config.block_size
    }

    pub fn transport(&self) -> &Arc<dyn HighwayTransport> {
        &self.transport
    }

    fn new_sequence(&self) -> u32 {
        self.sequence.fetch_add(1, Ordering::SeqCst)
    }

    /// Ensures a valid Highway session snapshot is cached, coalescing concurrent refreshes
    /// behind a single-flight lock so `HttpConn.0x6ff_501` is only sent once.
    async fn get_or_refresh_session(
        &self,
        service: &ServiceContext,
    ) -> anyhow::Result<HighwaySessionSnapshot> {
        if let Some(snapshot) = self.session.load().as_ref().as_ref()
            && !snapshot.is_expired(self.config.ticket_ttl)
            && !snapshot.servers.is_empty()
        {
            return Ok(snapshot.clone());
        }

        let _guard = self.refresh_lock.lock().await;

        // Double-check after acquiring the lock in case another task just refreshed.
        if let Some(snapshot) = self.session.load().as_ref().as_ref()
            && !snapshot.is_expired(self.config.ticket_ttl)
            && !snapshot.servers.is_empty()
        {
            return Ok(snapshot.clone());
        }

        self.refresh_ticket_locked(service).await
    }

    /// Forces a fresh `HttpConn.0x6ff_501` fetch, serialized via the single-flight lock.
    pub async fn refresh_ticket(&self, service: &ServiceContext) -> anyhow::Result<()> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh_ticket_locked(service).await?;
        Ok(())
    }

    async fn refresh_ticket_locked(
        &self,
        service: &ServiceContext,
    ) -> anyhow::Result<HighwaySessionSnapshot> {
        let mut resp = service.get_highway_ticket().await?;
        let servers = resp
            .servers
            .remove(&self.config.service_type)
            .filter(|list| !list.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "no highway servers returned for service_type {}",
                    self.config.service_type
                )
            })?;

        let snapshot = HighwaySessionSnapshot {
            sig_session: resp.sig_session,
            servers: servers.into(),
            fetched_at: Timestamp::now(),
        };
        self.session.store(Arc::new(Some(snapshot.clone())));
        self.active_server.store(0, Ordering::Release);
        debug!(
            servers = snapshot.servers.len(),
            transport = self.transport.name(),
            "refreshed highway ticket"
        );
        Ok(snapshot)
    }

    pub async fn upload<R: AsyncRead + AsyncSeek + Unpin>(
        &self,
        service: &ServiceContext,
        command_id: u32,
        data_stream: &mut R,
        file_size: usize,
        file_md5: [u8; 16],
        ext_info: Option<Bytes>,
    ) -> anyhow::Result<()> {
        let session = self.get_or_refresh_session(service).await?;
        data_stream.seek(SeekFrom::Start(0)).await?;

        let block_size_limit = self.config.block_size.max(1);
        let blocks = stream::try_unfold(
            (data_stream, 0usize),
            move |(data_stream, offset)| async move {
                if offset == file_size {
                    return Ok::<_, anyhow::Error>(None);
                }

                let block_size = block_size_limit.min(file_size - offset);
                let mut data = vec![0; block_size];
                data_stream.read_exact(&mut data).await.with_context(|| {
                    format!(
                        "highway block read failed: command_id={command_id}, offset={offset}, block_size={block_size}, file_size={file_size}"
                    )
                })?;

                Ok(Some((
                    (offset, Bytes::from(data)),
                    (data_stream, offset + block_size),
                )))
            },
        );

        blocks
            .try_for_each_concurrent(self.config.max_concurrency.max(1), |(offset, data)| {
                let session = session.clone();
                let ext_info = ext_info.clone();
                async move {
                    let block_size = data.len();
                    let block = Block {
                        offset,
                        file_size,
                        md5: *Md5::digest(&data).as_ref(),
                        file_md5,
                        data,
                    };

                    self.upload_block(service, &session, command_id, block, ext_info)
                        .await
                        .with_context(|| {
                            format!(
                                "highway block upload failed: command_id={command_id}, offset={offset}, block_size={block_size}, file_size={file_size}"
                            )
                        })
                }
            })
            .await?;

        Ok(())
    }

    #[tracing::instrument(
        skip_all,
        fields(
            command_id,
            transport = self.transport.name(),
            sequence = tracing::field::Empty,
            offset = block.offset,
            block_size = block.data.len(),
            file_size = block.file_size,
        ),
        err
    )]
    async fn upload_block(
        &self,
        service: &ServiceContext,
        session: &HighwaySessionSnapshot,
        command_id: u32,
        block: Block,
        ext_info: Option<Bytes>,
    ) -> anyhow::Result<()> {
        let server_count = session.servers.len();
        if server_count == 0 {
            anyhow::bail!("highway server list is empty");
        }

        let start_idx = self.active_server.load(Ordering::Acquire) % server_count;
        let auth = service.sso_auth();
        let app_id = service.app_info().app_id as u32;
        let mut last_err: Option<anyhow::Error> = None;

        for attempt in 0..server_count {
            let idx = (start_idx + attempt) % server_count;
            let server = session.servers[idx];
            let sequence = self.new_sequence();
            tracing::Span::current().record("sequence", sequence);

            let head = build_head(
                auth.uin,
                &auth.a2,
                app_id,
                &session.sig_session,
                command_id,
                sequence,
                attempt as u32,
                &block,
                ext_info.clone(),
            );
            let frame = HighwayFrame {
                head,
                body: block.data.clone(),
            };
            let target = HighwayUploadTarget {
                server,
                uin: auth.uin,
                command_id,
                sequence,
                attempt,
            };

            debug!(%server, attempt, "highway block upload started");
            match self.transport.send_frame(&target, frame).await {
                Ok(resp_data) => return parse_highway_response(resp_data),
                Err(HighwayTransportError::Fatal(err)) => return Err(err),
                Err(HighwayTransportError::Retryable(err)) => {
                    let next_idx = (idx + 1) % server_count;
                    let _ = self.active_server.compare_exchange(
                        idx,
                        next_idx,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    );
                    warn!(
                        %server,
                        attempt,
                        next_server = %session.servers[next_idx],
                        err = %err,
                        "highway transport retryable error, failing over"
                    );
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("all highway servers failed")))
    }
}

#[allow(clippy::too_many_arguments)]
fn build_head(
    uin: i64,
    a2: &Bytes,
    app_id: u32,
    ticket: &Bytes,
    command_id: u32,
    sequence: u32,
    retry_times: u32,
    block: &Block,
    ext_info: Option<Bytes>,
) -> Bytes {
    let head = DataHighwayHead {
        version: Some(1),
        uin: Some(uin.to_string()),
        command: Some("PicUp.DataUp".to_string()),
        seq: Some(sequence),
        retry_times: Some(retry_times),
        app_id: Some(app_id),
        data_flag: Some(16),
        command_id: Some(command_id),
        ..Default::default()
    };
    let seg_head = SegHead {
        service_id: Some(0),
        filesize: Some(block.file_size as u64),
        data_offset: Some(block.offset as u64),
        data_length: Some(block.data.len() as u32),
        service_ticket: Some(ticket.clone()),
        md5: Some(Bytes::copy_from_slice(block.md5.as_slice())),
        file_md5: Some(Bytes::copy_from_slice(block.file_md5.as_slice())),
        cache_addr: Some(0),
        cache_port: Some(0),
        ..Default::default()
    };
    let login_head = LoginSigHead {
        uint32_login_sig_type: Some(8),
        bytes_login_sig: Some(a2.clone()),
        app_id: Some(app_id),
    };
    let highway_head = ReqDataHighwayHead {
        msg_base_head: Some(head),
        msg_seg_head: Some(seg_head),
        bytes_req_extend_info: ext_info,
        timestamp: Some(0),
        msg_login_sig_head: Some(login_head),
    };
    highway_head.encode_to_vec().into()
}

pub(crate) fn parse_highway_response(data: Bytes) -> anyhow::Result<()> {
    let mut reader = Reader::new(data);

    if reader.read_u8()? != 0x28 {
        return Err(anyhow::anyhow!("invalid highway packet"));
    }
    let head_len = reader.read_i32()?;
    let body_len = reader.read_i32()?;
    if head_len < 0 || body_len < 0 {
        return Err(anyhow::anyhow!(
            "invalid highway frame lengths: head={head_len}, body={body_len}"
        ));
    }
    let head = reader.read_bytes(head_len as usize)?;
    let _body = reader.read_bytes(body_len as usize)?;

    if reader.read_u8()? != 0x29 {
        return Err(anyhow::anyhow!("invalid highway head"));
    }
    let ret = RespDataHighwayHead::decode(head)?;
    let ret_code = ret
        .msg_seg_head
        .as_ref()
        .and_then(|seg| seg.ret_code)
        .unwrap_or_default();
    debug!(
        error_code = ret.error_code.unwrap_or_default(),
        ret_code, "highway block result"
    );
    match ret.error_code.unwrap_or_default() {
        0 => Ok(()),
        error_code => Err(anyhow::anyhow!(
            "highway block upload failed error code {}",
            error_code
        )),
    }
}

