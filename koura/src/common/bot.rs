use std::{
    fmt::{Debug, Formatter},
    sync::{
        Arc, Mutex as StdMutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use delegate::delegate;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{InstrumentationScope, KeyValue, global, metrics::Gauge};
use tokio::{
    sync::{Mutex, mpsc},
    task::JoinHandle,
    time,
};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::{
    common::{
        App, AppInfo, Extensions, NetworkConfig, PacketContext, Session, Sign,
        cache::Cache,
        highway::HighWayContext,
        packet::{ConnEvent, ConnState, DisconnectReason},
    },
    event::{BotOffline, Dispatcher, Event, EventContext, OfflineReason, SessionExpired},
    service::{
        ServiceContext, SystemServiceExt, login::RegisterError,
        system::sso_heartbeat::DEFAULT_SSO_HEARTBEAT_INTERVAL,
    },
};

const MAX_CONSECUTIVE_SSO_HEARTBEAT_FAILURES: u32 = 2;

pub struct BotBuilder {
    app_info: AppInfo,
    session: Session,
    sign_provider: Option<Box<dyn Sign>>,
    dispatcher: Dispatcher,
    network_config: NetworkConfig,
    extensions: Extensions,
}

impl BotBuilder {
    fn new(app_info: AppInfo) -> Self {
        Self {
            app_info,
            session: rand::random(),
            sign_provider: None,
            dispatcher: Dispatcher::new(),
            network_config: NetworkConfig::default(),
            extensions: Extensions::new(),
        }
    }

    pub fn session(mut self, session: Session) -> Self {
        self.session = session;
        self
    }

    pub fn sign_provider(mut self, sign: Box<dyn Sign>) -> Self {
        self.sign_provider.replace(sign);
        self
    }

    pub fn app<S: Send + Sync + 'static>(mut self, app: App<S>) -> Self {
        self.dispatcher = app.into_dispatcher();
        self
    }

    pub fn network_config(mut self, config: NetworkConfig) -> Self {
        self.network_config = config;
        self
    }

    pub fn extension<T: Send + Sync + 'static>(mut self, value: T) -> Self {
        self.extensions.insert(value);
        self
    }

    pub async fn run(mut self) -> anyhow::Result<Arc<Bot>> {
        let app_info = Arc::new(self.app_info);
        self.session.sync_sso_auth();
        let session = Arc::new(self.session);
        let sso_auth = session.sso_auth_store();
        let sign_provider = self
            .sign_provider
            .ok_or_else(|| anyhow::anyhow!("sign provider not configured"))?;
        let sign_timeout = self.network_config.sign_timeout;
        let alive_interval = self.network_config.alive_interval;
        let alive_timeout = self.network_config.alive_timeout;
        let event = Arc::new(EventContext::new(self.dispatcher));

        self.extensions.insert(session.clone());
        let extensions = Arc::new(self.extensions);

        let (packet, conn_events) = PacketContext::connect_with(
            app_info.clone(),
            sso_auth.clone(),
            event.clone(),
            self.network_config,
        )
        .await?;
        let service = Arc::new(ServiceContext::new(
            app_info,
            sso_auth,
            extensions,
            sign_provider,
            sign_timeout,
            packet,
        ));
        let highway = Arc::new(HighWayContext::new(service.clone()));
        let cache = Arc::new(Cache::new(service.clone()));

        let shutdown = CancellationToken::new();

        let bot = Arc::new(Bot {
            online: AtomicBool::new(false),
            desired_online: AtomicBool::new(false),
            session,
            cache,
            event: event.clone(),
            service,
            highway,
            alive_interval,
            alive_timeout,
            shutdown: shutdown.clone(),
            alive_heartbeat_cancel: StdMutex::new(None),
            sso_heartbeat_cancel: StdMutex::new(None),
            supervisor_handle: Mutex::new(None),
            #[cfg(feature = "opentelemetry")]
            metrics: BotMetrics::new(),
        });
        event.bind_bot(Arc::downgrade(&bot));
        bot.start_alive_heartbeat();
        bot.spawn_supervisor(conn_events, shutdown).await;
        Ok(bot)
    }
}

pub struct Bot {
    pub(crate) online: AtomicBool,
    pub(crate) desired_online: AtomicBool,
    pub(crate) session: Arc<Session>,

    pub(crate) cache: Arc<Cache>,
    pub(crate) event: Arc<EventContext>,
    pub(crate) service: Arc<ServiceContext>,
    pub(crate) highway: Arc<HighWayContext>,

    alive_interval: Duration,
    alive_timeout: Duration,
    shutdown: CancellationToken,
    alive_heartbeat_cancel: StdMutex<Option<CancellationToken>>,
    sso_heartbeat_cancel: StdMutex<Option<CancellationToken>>,
    supervisor_handle: Mutex<Option<JoinHandle<()>>>,

    #[cfg(feature = "opentelemetry")]
    metrics: BotMetrics,
}

impl Debug for Bot {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "bot: {}, online: {}",
            self.session.uin(),
            self.online.load(Ordering::SeqCst)
        )
    }
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug)]
pub struct BotMetrics {
    online: Gauge<u64>,
}

#[cfg(feature = "opentelemetry")]
impl BotMetrics {
    fn new() -> Self {
        let scope = InstrumentationScope::builder(env!("CARGO_PKG_NAME"))
            .with_version(env!("CARGO_PKG_VERSION"))
            .build();
        let meter = global::meter_with_scope(scope);
        let online = meter.u64_gauge("online").build();

        Self { online }
    }
}

impl Bot {
    pub fn builder(app_info: AppInfo) -> BotBuilder {
        BotBuilder::new(app_info)
    }

    pub fn service(&self) -> &ServiceContext {
        &self.service
    }

    pub fn app_info(&self) -> &AppInfo {
        self.service.app_info()
    }

    pub fn extensions(&self) -> &Extensions {
        self.service.extensions()
    }

    pub fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    ) {
        self.online.store(online, Ordering::SeqCst);
        #[cfg(feature = "opentelemetry")]
        self.metrics.online.record(
            online as u64,
            &[
                KeyValue::new("uin", self.uin()),
                KeyValue::new("reason", reason.unwrap_or_default()),
            ],
        )
    }

    pub(crate) fn set_desired_online(&self, desired: bool) {
        self.desired_online.store(desired, Ordering::SeqCst);
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    delegate! {
        to self.cache {
            pub fn friends(&self) -> Arc<crate::common::FriendCache>;
            pub fn groups(&self) -> Arc<crate::common::GroupCache>;
            pub async fn refresh_friends(&self) -> anyhow::Result<(usize,usize)>;
            pub async fn refresh_group_info(&self) -> anyhow::Result<usize>;
            pub async fn refresh_group_members(&self, group: i64) -> anyhow::Result<usize>;
        }
    }

    pub(crate) fn emit<E: Event>(&self, event: E) {
        self.event.emit(event);
    }

    async fn spawn_supervisor(
        self: &Arc<Self>,
        conn_events: mpsc::Receiver<ConnEvent>,
        shutdown: CancellationToken,
    ) {
        let weak = Arc::downgrade(self);
        let handle = tokio::spawn(supervisor_loop(weak, conn_events, shutdown));
        *self.supervisor_handle.lock().await = Some(handle);
    }

    pub(crate) fn start_alive_heartbeat(&self) {
        let token = self.shutdown.child_token();
        {
            let mut slot = self
                .alive_heartbeat_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = slot.replace(token.clone()) {
                prev.cancel();
            }
        }

        let service = self.service.clone();
        let alive_interval = self.alive_interval;
        let alive_timeout = self.alive_timeout;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = time::sleep(alive_interval) => {}
                }

                let res = tokio::select! {
                    _ = token.cancelled() => break,
                    res = time::timeout(alive_timeout, service.heart_beat()) => res,
                };

                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if token.is_cancelled() {
                            break;
                        }
                        warn!(err = %e, "alive heartbeat failed");
                        if service.packet.state() == ConnState::Connected {
                            service.packet.force_reconnect("alive heartbeat failed");
                        }
                        break;
                    }
                    Err(_) => {
                        if token.is_cancelled() {
                            break;
                        }
                        warn!("alive heartbeat timeout");
                        if service.packet.state() == ConnState::Connected {
                            service.packet.force_reconnect("alive heartbeat timeout");
                        }
                        break;
                    }
                }
            }
        });
    }

    pub(crate) fn cancel_alive_heartbeat(&self) {
        let mut slot = self
            .alive_heartbeat_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(token) = slot.take() {
            token.cancel();
        }
    }

    pub(crate) fn start_sso_heartbeat(&self) {
        let token = self.shutdown.child_token();
        {
            let mut slot = self
                .sso_heartbeat_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = slot.replace(token.clone()) {
                prev.cancel();
            }
        }

        let service = self.service.clone();
        tokio::spawn(async move {
            let mut interval = DEFAULT_SSO_HEARTBEAT_INTERVAL;
            let mut consecutive_failures = 0u32;

            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = time::sleep(interval) => {}
                }

                match service.sso_heartbeat().await {
                    Ok(next_interval) => {
                        interval = next_interval;
                        consecutive_failures = 0;
                    }
                    Err(e) => {
                        if token.is_cancelled() {
                            break;
                        }
                        consecutive_failures += 1;
                        error!(
                            err = %e,
                            consecutive_failures,
                            "sso heartbeat failed"
                        );
                        if consecutive_failures >= MAX_CONSECUTIVE_SSO_HEARTBEAT_FAILURES {
                            service.packet.force_reconnect("sso heartbeat failed");
                            break;
                        }
                    }
                }
            }
        });
    }

    pub(crate) fn cancel_sso_heartbeat(&self) {
        let mut slot = self
            .sso_heartbeat_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(token) = slot.take() {
            token.cancel();
        }
    }

    pub(crate) fn handle_kick(&self, title: String, message: String) {
        warn!(title = %title, message = %message, "bot kicked by server");
        self.set_desired_online(false);
        self.cancel_alive_heartbeat();
        self.cancel_sso_heartbeat();
        self.service.packet.trigger_shutdown();
        self.shutdown.cancel();

        if self.online.swap(false, Ordering::SeqCst) {
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "kicked"),
                ],
            );
            self.emit(BotOffline {
                reason: OfflineReason::Kick { title, message },
            });
        }
    }

    pub async fn shutdown(&self) {
        self.set_desired_online(false);
        self.cancel_alive_heartbeat();
        self.cancel_sso_heartbeat();
        self.shutdown.cancel();
        self.service.packet.shutdown().await;

        let handle = self.supervisor_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }

        if self.online.swap(false, Ordering::SeqCst) {
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "shutdown"),
                ],
            );
            self.emit(BotOffline {
                reason: OfflineReason::Shutdown,
            });
        }
    }

    fn handle_network_disconnect(&self, generation: u64, reason: DisconnectReason) {
        self.cancel_alive_heartbeat();
        self.cancel_sso_heartbeat();
        if self.online.swap(false, Ordering::SeqCst) {
            warn!(generation, ?reason, "bot offline due to network disconnect");
            #[cfg(feature = "opentelemetry")]
            self.metrics.online.record(
                0,
                &[
                    KeyValue::new("uin", self.uin()),
                    KeyValue::new("reason", "disconnected"),
                ],
            );
            self.emit(BotOffline {
                reason: OfflineReason::Network,
            });
        }
    }

    async fn handle_reconnected(&self, generation: u64) {
        if !self.desired_online.load(Ordering::SeqCst) {
            return;
        }
        if !self.can_fast_login() {
            self.set_desired_online(false);
            self.emit(SessionExpired {
                msg: "session missing after reconnect".to_string(),
            });
            return;
        }

        match self.try_online().await {
            Ok(()) => {
                info!(generation, "bot restored online after reconnect");
            }
            Err(RegisterError::Transport(e)) => {
                warn!(
                    generation,
                    err = %e,
                    "register after reconnect failed due to transport error"
                );
                if self.desired_online.load(Ordering::SeqCst)
                    && !self.shutdown.is_cancelled()
                    && self.service.packet.state() == ConnState::Connected
                {
                    self.service
                        .packet
                        .force_reconnect("restore_online transport error");
                }
            }
            Err(RegisterError::Rejected(msg)) => {
                error!(generation, msg = %msg, "register after reconnect rejected");
                self.set_desired_online(false);
                self.emit(SessionExpired { msg });
            }
        }
    }
}

async fn supervisor_loop(
    weak: Weak<Bot>,
    mut conn_events: mpsc::Receiver<ConnEvent>,
    shutdown: CancellationToken,
) {
    loop {
        let event = tokio::select! {
            _ = shutdown.cancelled() => break,
            ev = conn_events.recv() => match ev {
                Some(ev) => ev,
                None => break,
            },
        };

        let Some(bot) = weak.upgrade() else {
            break;
        };

        match event {
            ConnEvent::Disconnected { generation, reason } => {
                if matches!(reason, DisconnectReason::Shutdown) {
                    break;
                }
                bot.handle_network_disconnect(generation, reason);
            }
            ConnEvent::Connected { generation } => {
                bot.start_alive_heartbeat();
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = bot.handle_reconnected(generation) => {}
                }
            }
        }
    }
}

impl Drop for Bot {
    fn drop(&mut self) {
        self.cancel_alive_heartbeat();
        self.cancel_sso_heartbeat();
        self.shutdown.cancel();
        self.service.packet.trigger_shutdown();
        self.set_online(
            false,
            #[cfg(feature = "opentelemetry")]
            Some("exited".to_string()),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use futures_util::{SinkExt, StreamExt};
    use koura_proto::{
        service::v2::KickNtReq,
        system::v2::{RegisterResponse, SsoSyncInfoResponse},
    };
    use prost::Message;
    use tokio::{
        net::{TcpListener, TcpStream},
        sync::{Notify, mpsc},
        time,
    };
    use tokio_util::codec::Framed;

    use super::Bot;
    use crate::{
        common::{
            App,
            network::{LengthCodec, Packet},
            packet::{
                ConnState,
                test_support::{
                    NoopSign, decode_client_sso_frame, encode_server_sso_frame, test_app_info,
                    test_config, test_session_with_sigs,
                },
            },
        },
        event::{BotOffline, BotOnline, KickEvent, OfflineReason, SessionExpired},
    };

    async fn reply_register(
        framed: &mut Framed<TcpStream, LengthCodec>,
        d2_key: &[u8; 16],
        msg: &str,
    ) {
        let p = framed.next().await.unwrap().unwrap();
        let (seq, cmd, _) = decode_client_sso_frame(p.0, d2_key).unwrap();
        assert_eq!(cmd, "trpc.msg.register_proxy.RegisterProxy.SsoInfoSync");
        let resp = SsoSyncInfoResponse {
            register_response: Some(RegisterResponse {
                msg: Some(msg.to_string()),
            }),
        }
        .encode_to_vec();
        framed
            .send(Packet(encode_server_sso_frame(seq, &cmd, &resp)))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn kick_stops_reconnect_and_emits_kick_offline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let session = test_session_with_sigs();
        let d2_key = session.wlogin_sigs.load().d2_key;

        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_srv = accepted.clone();
        let ready_to_kick = Arc::new(Notify::new());
        let ready_to_kick_srv = ready_to_kick.clone();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            accepted_srv.fetch_add(1, Ordering::SeqCst);
            let mut framed = Framed::new(socket, LengthCodec);
            reply_register(&mut framed, &d2_key, "register success").await;

            ready_to_kick_srv.notified().await;
            let kick_body = KickNtReq {
                tips_title: Some("下线通知".to_string()),
                tips_info: Some("账号在其他设备登录".to_string()),
                ..Default::default()
            }
            .encode_to_vec();
            framed
                .send(Packet(encode_server_sso_frame(
                    0,
                    "trpc.qq_new_tech.status_svc.StatusService.KickNT",
                    &kick_body,
                )))
                .await
                .unwrap();
            drop(framed);

            assert!(
                time::timeout(Duration::from_millis(200), listener.accept())
                    .await
                    .is_err(),
                "bot must not reconnect after KickNT"
            );
        });

        let (offline_tx, mut offline_rx) = mpsc::unbounded_channel();
        let (kick_tx, mut kick_rx) = mpsc::unbounded_channel();

        let app = App::new()
            .on_offline(move |_, ev: BotOffline| {
                let tx = offline_tx.clone();
                async move {
                    let _ = tx.send(ev.reason);
                    Ok::<(), anyhow::Error>(())
                }
            })
            .on::<KickEvent, _, _, anyhow::Error>(move |_, ev| {
                let tx = kick_tx.clone();
                async move {
                    let _ = tx.send(ev);
                    Ok(())
                }
            });

        let bot = Bot::builder(test_app_info())
            .session(session)
            .sign_provider(Box::new(NoopSign))
            .app(app)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        bot.online().await.unwrap();
        ready_to_kick.notify_one();

        let kick_ev = time::timeout(Duration::from_secs(1), kick_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kick_ev.title, "下线通知");

        assert!(matches!(
            time::timeout(Duration::from_secs(1), offline_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            OfflineReason::Kick { ref title, ref message }
                if title == "下线通知" && message == "账号在其他设备登录"
        ));
        assert!(
            time::timeout(Duration::from_millis(150), offline_rx.recv())
                .await
                .is_err(),
            "unexpected duplicate BotOffline"
        );

        assert!(!bot.online.load(Ordering::SeqCst));
        assert!(!bot.desired_online.load(Ordering::SeqCst));
        assert_eq!(accepted.load(Ordering::SeqCst), 1);

        bot.shutdown().await;
        assert_eq!(bot.service.packet.state(), ConnState::Closed);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn restore_online_retries_on_transport_error_and_stops_on_rejection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let session = test_session_with_sigs();
        let d2_key = session.wlogin_sigs.load().d2_key;

        let server = tokio::spawn(async move {
            // Conn 1: register ok -> drop.
            let mut f1 = Framed::new(listener.accept().await.unwrap().0, LengthCodec);
            reply_register(&mut f1, &d2_key, "register success").await;
            time::sleep(Duration::from_millis(30)).await;
            drop(f1);

            // Conn 2: drop during register (transient transport error).
            let mut f2 = Framed::new(listener.accept().await.unwrap().0, LengthCodec);
            let _ = f2.next().await.unwrap().unwrap();
            drop(f2);

            // Conn 3: register ok -> drop again.
            let mut f3 = Framed::new(listener.accept().await.unwrap().0, LengthCodec);
            reply_register(&mut f3, &d2_key, "register success").await;
            time::sleep(Duration::from_millis(30)).await;
            drop(f3);

            // Conn 4: server rejects -> must emit SessionExpired.
            let mut f4 = Framed::new(listener.accept().await.unwrap().0, LengthCodec);
            reply_register(&mut f4, &d2_key, "ticket expired").await;
            let _ = f4.next().await;
        });

        let (online_tx, mut online_rx) = mpsc::unbounded_channel();
        let (expired_tx, mut expired_rx) = mpsc::unbounded_channel();

        let app = App::new()
            .on_online(move |_, _: BotOnline| {
                let tx = online_tx.clone();
                async move {
                    let _ = tx.send(());
                    Ok::<(), anyhow::Error>(())
                }
            })
            .on_session_expired(move |_, ev: SessionExpired| {
                let tx = expired_tx.clone();
                async move {
                    let _ = tx.send(ev.msg);
                    Ok::<(), anyhow::Error>(())
                }
            });

        let bot = Bot::builder(test_app_info())
            .session(session)
            .sign_provider(Box::new(NoopSign))
            .app(app)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        bot.online().await.unwrap();
        time::timeout(Duration::from_secs(1), online_rx.recv())
            .await
            .unwrap()
            .unwrap();

        // Conn 2 failed transiently -> Conn 3 restores online without SessionExpired.
        time::timeout(Duration::from_secs(2), online_rx.recv())
            .await
            .unwrap()
            .unwrap();

        // Conn 4 rejects -> SessionExpired fires and clears desired_online.
        let expired_msg = time::timeout(Duration::from_secs(2), expired_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(expired_msg, "ticket expired");
        assert!(!bot.desired_online.load(Ordering::SeqCst));
        assert!(!bot.online.load(Ordering::SeqCst));

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn alive_heartbeat_timeout_triggers_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let (reconnected_tx, reconnected_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            // Conn 1: blackhole — read Heartbeat.Alive without replying and keep socket open.
            let (socket1, _) = listener.accept().await.unwrap();
            let mut framed1 = Framed::new(socket1, LengthCodec);
            let p1 = framed1.next().await.unwrap().unwrap();
            let (_, cmd1, _) = decode_client_sso_frame(p1.0, &[0; 16]).unwrap();
            assert_eq!(cmd1, "Heartbeat.Alive");
            let _hold_open = framed1;

            // Conn 2: healthy server replies to Heartbeat.Alive.
            let (socket2, _) = listener.accept().await.unwrap();
            let _ = reconnected_tx.send(());
            let mut framed2 = Framed::new(socket2, LengthCodec);
            while let Some(Ok(p)) = framed2.next().await {
                let (s, c, b) = decode_client_sso_frame(p.0, &[0; 16]).unwrap();
                framed2
                    .send(Packet(encode_server_sso_frame(s, &c, &b)))
                    .await
                    .unwrap();
            }
        });

        let mut cfg = test_config(addr);
        cfg.alive_interval = Duration::from_millis(40);
        cfg.alive_timeout = Duration::from_millis(40);

        let bot = Bot::builder(test_app_info())
            .session(test_session_with_sigs())
            .sign_provider(Box::new(NoopSign))
            .network_config(cfg)
            .run()
            .await
            .unwrap();

        time::timeout(Duration::from_secs(1), reconnected_rx)
            .await
            .unwrap()
            .unwrap();

        // After reconnect, Heartbeat.Alive succeeds on the new connection.
        use crate::service::SystemServiceExt;
        bot.service().heart_beat().await.unwrap();

        bot.shutdown().await;
        server.await.unwrap();
    }
}
