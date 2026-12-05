use std::{
    fmt::{Debug, Formatter},
    io,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use arc_swap::ArcSwap;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use koura_proto::common::v2::SsoSecureInfo;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{InstrumentationScope, KeyValue, global, metrics::Counter};
use thiserror::Error;
use tokio::{
    net::TcpStream,
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, Instant},
};
use tokio_util::{codec::Framed, sync::CancellationToken};
use tracing::{debug, error, info, warn};

use crate::{
    common::{
        AppInfo, SsoAuth,
        network::{LengthCodec, NetworkConfig, Packet, TcpConnector, reconnect_delay},
    },
    event::EventContext,
    service::{Metadata, PacketEnv, packet::sso_packet::SsoPacket},
};

const SEND_CHANNEL_CAPACITY: usize = 256;
const WRITE_CHANNEL_CAPACITY: usize = 256;
const CTRL_CHANNEL_CAPACITY: usize = 16;
const CONN_EVENT_CAPACITY: usize = 32;
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum PacketError {
    #[error("connection disconnected")]
    Disconnected,
    #[error("transport closed")]
    Closed,
    #[error("packet request timeout")]
    Timeout,
    #[error("sign request timeout")]
    SignTimeout,
    #[error("sign failed: {0}")]
    Sign(#[source] anyhow::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnState {
    Connected,
    Reconnecting,
    Closed,
}

#[derive(Debug, Clone, Error)]
pub(crate) enum DisconnectReason {
    #[error("peer closed")]
    PeerClosed,
    #[error("io error: {0}")]
    Io(String),
    #[error("write timeout")]
    WriteTimeout,
    #[error("forced reconnect: {0}")]
    Forced(&'static str),
    #[error("shutdown")]
    Shutdown,
}

#[derive(Debug, Clone)]
pub(crate) enum ConnEvent {
    Connected {
        generation: u64,
    },
    Disconnected {
        generation: u64,
        reason: DisconnectReason,
    },
}

struct OutboundRequest {
    seq: i32,
    data: Bytes,
    reply: oneshot::Sender<Result<SsoPacket, PacketError>>,
}

enum ControlCmd {
    ForceReconnect(&'static str),
    Shutdown,
}

enum SessionExit {
    Disconnected(DisconnectReason),
    Shutdown,
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug)]
struct PacketMetrics {
    sso_tx: Counter<u64>,
    sso_rx: Counter<u64>,
}

#[cfg(feature = "opentelemetry")]
impl PacketMetrics {
    fn new() -> Self {
        let scope = InstrumentationScope::builder(env!("CARGO_PKG_NAME"))
            .with_version(env!("CARGO_PKG_VERSION"))
            .build();
        let meter = global::meter_with_scope(scope);
        let sso_tx = meter.u64_counter("sso_tx").build();
        let sso_rx = meter.u64_counter("sso_rx").build();
        Self { sso_tx, sso_rx }
    }
}

pub(crate) struct PacketContext {
    app_info: Arc<AppInfo>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    sequence: AtomicI32,
    config: NetworkConfig,

    send_tx: mpsc::Sender<OutboundRequest>,
    ctrl_tx: mpsc::Sender<ControlCmd>,
    shutdown: CancellationToken,
    state_rx: watch::Receiver<ConnState>,
    actor_handle: Mutex<Option<JoinHandle<()>>>,

    #[cfg(feature = "opentelemetry")]
    metrics: Arc<PacketMetrics>,
}

impl Debug for PacketContext {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacketContext")
            .field("state", &*self.state_rx.borrow())
            .field("addr", &self.config.addr)
            .finish_non_exhaustive()
    }
}

impl PacketContext {
    pub(crate) async fn connect_with(
        app_info: Arc<AppInfo>,
        sso_auth: Arc<ArcSwap<SsoAuth>>,
        event: Arc<EventContext>,
        config: NetworkConfig,
    ) -> Result<(Self, mpsc::Receiver<ConnEvent>), io::Error> {
        let connector = TcpConnector::new(config.clone());
        let initial_framed = connector.connect().await?;

        #[cfg(feature = "opentelemetry")]
        let metrics = Arc::new(PacketMetrics::new());

        let sequence = AtomicI32::new(1);
        let (send_tx, send_rx) = mpsc::channel(SEND_CHANNEL_CAPACITY);
        let (ctrl_tx, ctrl_rx) = mpsc::channel(CTRL_CHANNEL_CAPACITY);
        let (event_tx, event_rx) = mpsc::channel(CONN_EVENT_CAPACITY);
        let (state_tx, state_rx) = watch::channel(ConnState::Connected);
        let shutdown = CancellationToken::new();

        let actor = PacketActor {
            connector,
            config: config.clone(),
            app_info: app_info.clone(),
            sso_auth: sso_auth.clone(),
            event,
            send_rx,
            ctrl_rx,
            event_tx,
            state_tx,
            shutdown: shutdown.clone(),
            #[cfg(feature = "opentelemetry")]
            metrics: metrics.clone(),
        };

        let actor_handle = tokio::spawn(actor.run(initial_framed));

        Ok((
            Self {
                app_info,
                sso_auth,
                sequence,
                config,
                send_tx,
                ctrl_tx,
                shutdown,
                state_rx,
                actor_handle: Mutex::new(Some(actor_handle)),
                #[cfg(feature = "opentelemetry")]
                metrics,
            },
            event_rx,
        ))
    }

    pub(crate) fn next_sequence(&self) -> i32 {
        self.sequence.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.shutdown.is_cancelled() || *self.state_rx.borrow() == ConnState::Closed
    }

    #[allow(dead_code)]
    pub(crate) fn state(&self) -> ConnState {
        *self.state_rx.borrow()
    }

    pub(crate) fn force_reconnect(&self, reason: &'static str) {
        let _ = self.ctrl_tx.try_send(ControlCmd::ForceReconnect(reason));
    }

    pub(crate) fn trigger_shutdown(&self) {
        self.shutdown.cancel();
        let _ = self.ctrl_tx.try_send(ControlCmd::Shutdown);
    }

    pub(crate) async fn shutdown(&self) {
        self.trigger_shutdown();
        let handle = self.actor_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    pub(crate) async fn send_sso_request(
        &self,
        sso_packet: SsoPacket,
        metadata: &Metadata,
        secure_info: Option<SsoSecureInfo>,
    ) -> Result<SsoPacket, PacketError> {
        if self.is_closed() {
            return Err(PacketError::Closed);
        }

        let app_info = self.app_info.deref();
        let auth = self.sso_auth.load();

        let data = sso_packet.encode(metadata, app_info, auth.as_ref(), secure_info);
        let seq = sso_packet.sequence;
        let command = sso_packet.command;
        let packet_len = sso_packet.data.len();

        let (reply_tx, reply_rx) = oneshot::channel();
        let req = OutboundRequest {
            seq,
            data,
            reply: reply_tx,
        };

        let send_and_wait = async {
            self.send_tx
                .send(req)
                .await
                .map_err(|_| PacketError::Closed)?;

            #[cfg(feature = "opentelemetry")]
            self.metrics.sso_tx.add(
                1,
                &[
                    KeyValue::new("uin", auth.uin),
                    KeyValue::new("command", command.clone()),
                ],
            );

            debug!(seq, command, packet_len, "send packet");

            reply_rx
                .await
                .unwrap_or_else(|_| Err(PacketError::Disconnected))
        };

        time::timeout(self.config.request_timeout, send_and_wait)
            .await
            .map_err(|_| PacketError::Timeout)?
    }
}

impl Drop for PacketContext {
    fn drop(&mut self) {
        self.trigger_shutdown();
    }
}

struct PacketActor {
    connector: TcpConnector,
    config: NetworkConfig,
    app_info: Arc<AppInfo>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    event: Arc<EventContext>,

    send_rx: mpsc::Receiver<OutboundRequest>,
    ctrl_rx: mpsc::Receiver<ControlCmd>,
    event_tx: mpsc::Sender<ConnEvent>,
    state_tx: watch::Sender<ConnState>,
    shutdown: CancellationToken,

    #[cfg(feature = "opentelemetry")]
    metrics: Arc<PacketMetrics>,
}

impl PacketActor {
    async fn run(mut self, initial_framed: Framed<TcpStream, LengthCodec>) {
        let mut generation = 1u64;
        let mut current = Some(initial_framed);
        let mut attempt = 0u32;
        let mut pending: AHashMap<i32, oneshot::Sender<Result<SsoPacket, PacketError>>> =
            AHashMap::new();

        loop {
            let framed = match current.take() {
                Some(framed) => framed,
                None => match self.reconnect_with_backoff(&mut attempt).await {
                    Some(framed) => {
                        generation += 1;
                        let _ = self.state_tx.send(ConnState::Connected);
                        let _ = self.event_tx.try_send(ConnEvent::Connected { generation });
                        info!(generation, attempt, "tcp reconnected");
                        framed
                    }
                    None => break,
                },
            };

            let connected_at = Instant::now();
            let exit = self.run_session(framed, &mut pending).await;

            // Fail every in-flight request for this connection immediately.
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err(PacketError::Disconnected));
            }

            match exit {
                SessionExit::Shutdown => {
                    let _ = self.state_tx.send(ConnState::Closed);
                    let _ = self.event_tx.try_send(ConnEvent::Disconnected {
                        generation,
                        reason: DisconnectReason::Shutdown,
                    });
                    break;
                }
                SessionExit::Disconnected(reason) => {
                    if self.shutdown.is_cancelled() {
                        let _ = self.state_tx.send(ConnState::Closed);
                        let _ = self.event_tx.try_send(ConnEvent::Disconnected {
                            generation,
                            reason: DisconnectReason::Shutdown,
                        });
                        break;
                    }

                    warn!(generation, reason = %reason, "tcp session ended");
                    let _ = self.state_tx.send(ConnState::Reconnecting);
                    let _ = self
                        .event_tx
                        .try_send(ConnEvent::Disconnected { generation, reason });

                    if connected_at.elapsed() >= self.config.stable_duration {
                        attempt = 0;
                    } else {
                        attempt = attempt.saturating_add(1);
                    }
                }
            }
        }

        let _ = self.state_tx.send(ConnState::Closed);
        while let Ok(req) = self.send_rx.try_recv() {
            let _ = req.reply.send(Err(PacketError::Closed));
        }
        info!("packet actor stopped");
    }

    async fn reconnect_with_backoff(
        &mut self,
        attempt: &mut u32,
    ) -> Option<Framed<TcpStream, LengthCodec>> {
        loop {
            if self.shutdown.is_cancelled() {
                return None;
            }

            let delay = self.compute_backoff(*attempt);
            let sleep = time::sleep(delay);
            tokio::pin!(sleep);

            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    _ = self.shutdown.cancelled() => return None,
                    cmd = self.ctrl_rx.recv() => match cmd {
                        Some(ControlCmd::Shutdown) | None => return None,
                        Some(ControlCmd::ForceReconnect(_)) => {}
                    },
                    req = self.send_rx.recv() => match req {
                        Some(req) => {
                            let _ = req.reply.send(Err(PacketError::Disconnected));
                        }
                        None => return None,
                    }
                }
            }

            let connect_fut = self.connector.connect();
            tokio::pin!(connect_fut);

            let connect_res = loop {
                tokio::select! {
                    res = &mut connect_fut => break res,
                    _ = self.shutdown.cancelled() => return None,
                    cmd = self.ctrl_rx.recv() => match cmd {
                        Some(ControlCmd::Shutdown) | None => return None,
                        Some(ControlCmd::ForceReconnect(_)) => {}
                    },
                    req = self.send_rx.recv() => match req {
                        Some(req) => {
                            let _ = req.reply.send(Err(PacketError::Disconnected));
                        }
                        None => return None,
                    }
                }
            };

            match connect_res {
                Ok(framed) => return Some(framed),
                Err(e) => {
                    warn!(err = %e, attempt = *attempt, "tcp reconnect failed");
                    *attempt = attempt.saturating_add(1);
                }
            }
        }
    }

    fn compute_backoff(&self, attempt: u32) -> Duration {
        #[cfg(test)]
        if let Some(d) = self.config.test_reconnect_delay {
            return d;
        }
        reconnect_delay(attempt)
    }

    async fn run_session(
        &mut self,
        framed: Framed<TcpStream, LengthCodec>,
        pending: &mut AHashMap<i32, oneshot::Sender<Result<SsoPacket, PacketError>>>,
    ) -> SessionExit {
        let (mut sink, mut stream) = framed.split();
        let (write_tx, mut write_rx) = mpsc::channel::<Bytes>(WRITE_CHANNEL_CAPACITY);
        let write_timeout = self.config.write_timeout;

        let write_loop = async move {
            while let Some(frame) = write_rx.recv().await {
                match time::timeout(write_timeout, sink.send(Packet(frame))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(DisconnectReason::Io(e.to_string())),
                    Err(_) => return Err(DisconnectReason::WriteTimeout),
                }
            }
            let _ = time::timeout(CLOSE_FLUSH_TIMEOUT, sink.close()).await;
            Ok(())
        };
        tokio::pin!(write_loop);

        loop {
            if self.shutdown.is_cancelled() {
                drop(write_tx);
                let _ = write_loop.await;
                return SessionExit::Shutdown;
            }

            tokio::select! {
                _ = self.shutdown.cancelled() => {
                    info!(reason = "local", "tcp disconnecting");
                    drop(write_tx);
                    let _ = write_loop.await;
                    return SessionExit::Shutdown;
                }

                cmd = self.ctrl_rx.recv() => match cmd {
                    Some(ControlCmd::Shutdown) | None => {
                        info!(reason = "shutdown", "tcp disconnecting");
                        drop(write_tx);
                        let _ = write_loop.await;
                        return SessionExit::Shutdown;
                    }
                    Some(ControlCmd::ForceReconnect(reason)) => {
                        warn!(reason, "force reconnect requested");
                        return SessionExit::Disconnected(DisconnectReason::Forced(reason));
                    }
                },

                packet = stream.next() => match packet {
                    Some(Ok(packet)) => {
                        self.handle_incoming(packet, pending);
                        if self.shutdown.is_cancelled() {
                            drop(write_tx);
                            let _ = write_loop.await;
                            return SessionExit::Shutdown;
                        }
                    }
                    Some(Err(e)) => {
                        error!(reason = "error", err = %e, "tcp read error");
                        return SessionExit::Disconnected(DisconnectReason::Io(e.to_string()));
                    }
                    None => {
                        info!(reason = "peer", "tcp closed by peer");
                        return SessionExit::Disconnected(DisconnectReason::PeerClosed);
                    }
                },

                outbound = next_send(&write_tx, &mut self.send_rx) => match outbound {
                    Some((permit, req)) => {
                        if req.reply.is_closed() {
                            continue;
                        }
                        if pending.len() >= 64 {
                            pending.retain(|_, tx| !tx.is_closed());
                        }
                        pending.insert(req.seq, req.reply);
                        permit.send(req.data);
                    }
                    None => {
                        drop(write_tx);
                        let _ = write_loop.await;
                        return SessionExit::Shutdown;
                    }
                },

                write_res = &mut write_loop => match write_res {
                    Ok(()) => return SessionExit::Shutdown,
                    Err(reason) => return SessionExit::Disconnected(reason),
                },
            }
        }
    }

    fn handle_incoming(
        &self,
        packet: Packet,
        pending: &mut AHashMap<i32, oneshot::Sender<Result<SsoPacket, PacketError>>>,
    ) {
        let auth = self.sso_auth.load();
        match SsoPacket::decode(packet.0, auth.as_ref()) {
            Ok(pkt) => {
                #[cfg(feature = "opentelemetry")]
                self.metrics.sso_rx.add(
                    1,
                    &[
                        KeyValue::new("uin", auth.uin),
                        KeyValue::new("command", pkt.command.clone()),
                    ],
                );

                debug!(
                    command = pkt.command,
                    seq = pkt.sequence,
                    packet_len = pkt.data.len(),
                    "received packet"
                );

                match pending.remove(&pkt.sequence) {
                    Some(sender) => {
                        let _ = sender.send(Ok(pkt));
                    }
                    None => {
                        let env = PacketEnv {
                            app_info: self.app_info.deref(),
                            auth: auth.as_ref(),
                        };
                        if let Err(e) = self.event.decode(pkt, &env) {
                            error!(err = ?e, "failed to decode packet");
                        }
                    }
                }
            }
            Err(e) => {
                error!(err = %e, "error decoding Sso packet");
            }
        }
    }
}

/// Cancel-safe helper: acquires write-channel capacity before pulling a request
/// from `send_rx`, guaranteeing backpressure without dropping queued requests.
async fn next_send(
    write_tx: &mpsc::Sender<Bytes>,
    send_rx: &mut mpsc::Receiver<OutboundRequest>,
) -> Option<(mpsc::OwnedPermit<Bytes>, OutboundRequest)> {
    let permit = write_tx.clone().reserve_owned().await.ok()?;
    let req = send_rx.recv().await?;
    Some((permit, req))
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use koura_proto::common::v2::SsoSecureInfo;

    use crate::{
        common::{
            AppInfo, NetworkConfig, Protocol, Session, Sig, Sign, SignContext, WtLoginSdkInfo,
        },
        service::EncryptType,
        utils::{
            binary::{Prefix, Reader, Writer},
            crypto::tea,
        },
    };

    #[derive(Debug)]
    pub(crate) struct NoopSign;

    #[async_trait]
    impl Sign for NoopSign {
        async fn get_sec_sign(
            &self,
            _ctx: &SignContext<'_>,
        ) -> anyhow::Result<Option<SsoSecureInfo>> {
            Ok(None)
        }
    }

    pub(crate) fn test_config(addr: impl Into<String>) -> NetworkConfig {
        NetworkConfig {
            addr: addr.into(),
            connect_timeout: Duration::from_secs(2),
            write_timeout: Duration::from_secs(2),
            request_timeout: Duration::from_secs(2),
            alive_interval: Duration::from_secs(30),
            alive_timeout: Duration::from_secs(5),
            test_reconnect_delay: Some(Duration::from_millis(20)),
            ..Default::default()
        }
    }

    pub(crate) fn test_app_info() -> AppInfo {
        AppInfo {
            os: "Mac".to_string(),
            vendor_os: "mac".to_string(),
            kernel: "Darwin".to_string(),
            current_version: "7.0.1".to_string(),
            pt_version: "2.0.0".to_string(),
            sso_version: 23,
            package_name: "com.tencent.qq".to_string(),
            apk_signature_md5: Bytes::from_static(b"test"),
            sdk_info: WtLoginSdkInfo {
                sdk_build_time: 0,
                sdk_version: "nt.wtlogin.0.0.1".to_string(),
                misc_bitmap: 0,
                sub_sigmap: 0,
                main_sigmap: Sig::empty(),
            },
            app_id: 1,
            sub_app_id: 1,
            qua: "TEST".to_string(),
            app_client_version: 1,
            protocol: Protocol::MACOS,
        }
    }

    pub(crate) fn test_session_with_sigs() -> Session {
        let session = Session::new();
        session
            .update_bot_info(|info| {
                info.uin = 123456789;
                info.uid = "u_test".to_string();
                Ok(())
            })
            .unwrap();
        session
            .update_wlogin_sigs(|sigs| {
                sigs.a2 = Bytes::from_static(b"test_a2");
                sigs.d2 = Bytes::from_static(b"test_d2");
                sigs.d2_key = [0x42; 16];
                Ok(())
            })
            .unwrap();
        session
    }

    pub(crate) fn decode_client_sso_frame(
        raw: Bytes,
        d2_key: &[u8; 16],
    ) -> anyhow::Result<(i32, String, Bytes)> {
        let mut r = Reader::new(raw);
        let protocol = r.read_u32()?;
        let encrypt_type = r.read_u8()?;
        let simple_seq = match protocol {
            12 => {
                if encrypt_type == EncryptType::D2 as u8 {
                    let _ = r.read_bytes_with_prefix(Prefix::U32, true)?;
                } else {
                    let _ = r.read_u32()?;
                }
                None
            }
            13 => Some(r.read_u32()? as i32),
            other => anyhow::bail!("unexpected protocol {other}"),
        };
        let _ = r.read_u8()?;
        let _ = r.read_string_with_prefix(Prefix::U32, true)?;
        let cipher = r.bytes();

        let plain = match EncryptType::from_repr(encrypt_type) {
            Some(EncryptType::None) => cipher,
            Some(EncryptType::Empty) => tea::decrypt(cipher, &[0u8; 16]),
            Some(EncryptType::D2) => tea::decrypt(cipher, d2_key),
            None => anyhow::bail!("unknown encrypt type {encrypt_type}"),
        };

        let mut frame = Reader::new(plain);
        let head = frame.read_bytes_with_prefix(Prefix::U32, true)?;
        let body = frame.read_bytes_with_prefix(Prefix::U32, true)?;

        let mut hr = Reader::new(head);
        let (seq, command) = match simple_seq {
            Some(seq) => (seq, hr.read_string_with_prefix(Prefix::U32, true)?),
            None => {
                let seq = hr.read_u32()? as i32;
                let _ = hr.read_u32()?;
                let _ = hr.read_u32()?;
                let _ = hr.read_bytes(12)?;
                let _ = hr.read_bytes_with_prefix(Prefix::U32, true)?;
                (seq, hr.read_string_with_prefix(Prefix::U32, true)?)
            }
        };

        Ok((seq, command, body))
    }

    pub(crate) fn encode_server_sso_frame(seq: i32, command: &str, body: &[u8]) -> Bytes {
        encode_server_sso_frame_with_status(seq, 0, "", command, body)
    }

    pub(crate) fn encode_server_sso_frame_with_status(
        seq: i32,
        ret_code: i32,
        extra: &str,
        command: &str,
        body: &[u8],
    ) -> Bytes {
        let mut sso = Writer::new();
        sso.write_with_prefix(Prefix::U32, true, |w| {
            w.write_i32(seq)
                .write_i32(ret_code)
                .write_str_with_prefix(Prefix::U32, true, extra)
                .write_str_with_prefix(Prefix::U32, true, command)
                .write_bytes_with_prefix(Prefix::U32, true, [])
                .write_u32(0)
                .write_bytes_with_prefix(Prefix::U32, true, []);
        });
        sso.write_bytes_with_prefix(Prefix::U32, true, body);

        let mut outer = Writer::new();
        outer
            .write_u32(12)
            .write_u8(EncryptType::None as u8)
            .write_u8(0)
            .write_str_with_prefix(Prefix::U32, true, "123456789")
            .write_bytes(sso.to_bytes());
        outer.to_bytes()
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, sync::mpsc, time};
    use tokio_util::codec::Framed;

    use super::{
        ConnEvent, ConnState, DisconnectReason, PacketContext, PacketError,
        test_support::{
            decode_client_sso_frame, encode_server_sso_frame, test_app_info, test_config,
            test_session_with_sigs,
        },
    };
    use crate::{
        common::{
            Extensions, Protocol,
            network::{LengthCodec, NetworkConfig, Packet},
        },
        event::{EventBus, EventContext, PushRouter},
        service::{EncryptType, Metadata, RequestType, packet::sso_packet::SsoPacket},
    };

    const TEST_META: Metadata = Metadata {
        encrypt_type: EncryptType::None,
        request_type: RequestType::Simple,
        support_protocols: Protocol::all(),
    };

    async fn connect_test_packet(cfg: NetworkConfig) -> (PacketContext, mpsc::Receiver<ConnEvent>) {
        let session = test_session_with_sigs();
        PacketContext::connect_with(
            Arc::new(test_app_info()),
            session.sso_auth_store(),
            Arc::new(EventContext::new(
                PushRouter::new(),
                EventBus::new(),
                Arc::new(Extensions::new()),
                tokio_util::task::TaskTracker::new(),
            )),
            cfg,
        )
        .await
        .unwrap()
    }

    fn make_req(seq: i32, cmd: &str, body: &'static [u8]) -> SsoPacket {
        SsoPacket {
            command: cmd.to_string(),
            data: Bytes::from_static(body),
            sequence: seq,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn multiplexes_out_of_order_responses() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);
            let p1 = framed.next().await.unwrap().unwrap();
            let p2 = framed.next().await.unwrap().unwrap();
            let (s1, c1, b1) = decode_client_sso_frame(p1.0, &[0; 16]).unwrap();
            let (s2, c2, b2) = decode_client_sso_frame(p2.0, &[0; 16]).unwrap();

            framed
                .send(Packet(encode_server_sso_frame(s2, &c2, &b2)))
                .await
                .unwrap();
            framed
                .send(Packet(encode_server_sso_frame(s1, &c1, &b1)))
                .await
                .unwrap();
        });

        let (ctx, _events) = connect_test_packet(test_config(addr)).await;
        let (r1, r2) = tokio::join!(
            ctx.send_sso_request(
                make_req(ctx.next_sequence(), "Test.One", b"one"),
                &TEST_META,
                None,
            ),
            ctx.send_sso_request(
                make_req(ctx.next_sequence(), "Test.Two", b"two"),
                &TEST_META,
                None,
            ),
        );

        assert_eq!(r1.unwrap().data, Bytes::from_static(b"one"));
        assert_eq!(r2.unwrap().data, Bytes::from_static(b"two"));

        ctx.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn disconnect_fails_inflight_fast_fails_backoff_and_shuts_down() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            // Read one request and drop TCP without replying, then ensure no reconnect after shutdown.
            let (socket1, _) = listener.accept().await.unwrap();
            let mut framed1 = Framed::new(socket1, LengthCodec);
            let _ = framed1.next().await.unwrap().unwrap();
            drop(framed1);

            let extra = time::timeout(Duration::from_millis(200), listener.accept()).await;
            assert!(extra.is_err(), "unexpected reconnect after shutdown");
        });

        let mut cfg = test_config(addr);
        cfg.request_timeout = Duration::from_secs(5);
        cfg.test_reconnect_delay = Some(Duration::from_secs(5));
        let (ctx, mut events) = connect_test_packet(cfg).await;

        // 1. In-flight request fails immediately on peer disconnect.
        let started = time::Instant::now();
        let err = ctx
            .send_sso_request(
                make_req(ctx.next_sequence(), "Test.Inflight", b"x"),
                &TEST_META,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PacketError::Disconnected));
        assert!(started.elapsed() < Duration::from_millis(200));

        assert!(matches!(
            time::timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap()
                .unwrap(),
            ConnEvent::Disconnected {
                generation: 1,
                reason: DisconnectReason::PeerClosed
            }
        ));
        assert_eq!(ctx.state(), ConnState::Reconnecting);

        // 2. New request during backoff fast-fails instead of waiting 5s.
        let started = time::Instant::now();
        let err = ctx
            .send_sso_request(
                make_req(ctx.next_sequence(), "Test.Backoff", b"x"),
                &TEST_META,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, PacketError::Disconnected));
        assert!(started.elapsed() < Duration::from_millis(200));

        // 3. Shutdown cancels backoff immediately and rejects further sends.
        let started = time::Instant::now();
        ctx.shutdown().await;
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(ctx.state(), ConnState::Closed);
        assert!(matches!(
            ctx.send_sso_request(
                make_req(ctx.next_sequence(), "Test.Closed", b"x"),
                &TEST_META,
                None,
            )
            .await
            .unwrap_err(),
            PacketError::Closed
        ));

        server.await.unwrap();
    }
}
