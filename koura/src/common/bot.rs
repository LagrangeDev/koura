use std::{
    any::TypeId,
    fmt::{Debug, Formatter},
    future::Future,
    sync::{Arc, Weak},
};

use anyhow::Context as _;
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    common::{
        App, AppInfo, Cache, Extensions, FriendCache, GroupCache, NetworkConfig, PacketContext,
        Session, Sign,
        packet::{ConnEvent, DisconnectReason},
    },
    event::{Event, EventBus, EventContext},
    highway::HighwayClient,
    plugin::{
        LifecycleHooks, Plugin, PluginBuilder, PluginGroup, PluginGroupBuilder, SessionManager,
        SessionPlugin, StandardPlugins, UidResolver,
    },
    service::ServiceContext,
    utils::InternedStr,
};

pub struct BotBuilder {
    app_info: AppInfo,
    session_override: Option<Session>,
    sign_provider: Option<Box<dyn Sign>>,
    event_bus: EventBus,
    network_config: NetworkConfig,
    extensions: Extensions,
    use_standard_plugins: bool,
    plugin_groups: Vec<PluginGroupBuilder>,
    plugins: Vec<(TypeId, Box<dyn Plugin>)>,
}

impl BotBuilder {
    fn new(app_info: AppInfo) -> Self {
        Self {
            app_info,
            session_override: None,
            sign_provider: None,
            event_bus: EventBus::new(),
            network_config: NetworkConfig::default(),
            extensions: Extensions::new(),
            use_standard_plugins: true,
            plugin_groups: Vec::new(),
            plugins: Vec::new(),
        }
    }

    pub fn session(mut self, session: Session) -> Self {
        self.session_override = Some(session);
        self
    }

    pub fn sign_provider(mut self, sign: Box<dyn Sign>) -> Self {
        self.sign_provider.replace(sign);
        self
    }

    /// Merges handlers from an [`App`] into the unified [`EventBus`].
    /// Can be called multiple times without overwriting previous handlers.
    pub fn app<S: Send + Sync + 'static>(mut self, app: App<S>) -> Self {
        self.event_bus.merge(app.into_event_bus());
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

    /// Opts out of automatically mounting [`StandardPlugins`], allowing a minimal custom runtime.
    pub fn minimal(mut self) -> Self {
        self.use_standard_plugins = false;
        self
    }

    /// Adds a plugin (replacing any standard/previous plugin of the same concrete type).
    pub fn plugin<P: Plugin>(mut self, plugin: P) -> Self {
        self.plugins.push((TypeId::of::<P>(), Box::new(plugin)));
        self
    }

    /// Adds a [`PluginGroup`]. Passing [`StandardPlugins`] disables the implicit default mount
    /// so its customizations (`set` / `disable`) take full effect.
    pub fn plugins<G: PluginGroup + 'static>(mut self, group: G) -> Self {
        if TypeId::of::<G>() == TypeId::of::<StandardPlugins>() {
            self.use_standard_plugins = false;
        }
        self.plugin_groups.push(group.build());
        self
    }

    pub async fn run(mut self) -> anyhow::Result<Arc<Bot>> {
        let sign_provider = self
            .sign_provider
            .ok_or_else(|| anyhow::anyhow!("sign provider not configured"))?;

        // Assemble final plugin list.
        let mut group_builder = if self.use_standard_plugins {
            StandardPlugins::new().build()
        } else {
            PluginGroupBuilder::new()
        };

        for group in self.plugin_groups {
            for (id, plugin) in group.into_entries() {
                group_builder.add_boxed(id, plugin);
            }
        }

        if let Some(session) = self.session_override.take() {
            group_builder = group_builder.set(SessionPlugin::new(session));
        }

        for (id, plugin) in self.plugins {
            group_builder.add_boxed(id, plugin);
        }

        let plugins = group_builder.into_plugins();

        // Phase 1: build all plugins and merge user-provided extensions & event handlers.
        let mut plugin_builder = PluginBuilder::new(self.app_info, self.network_config);
        plugin_builder.extensions_mut().extend(self.extensions);

        for plugin in &plugins {
            plugin
                .build(&mut plugin_builder)
                .with_context(|| format!("plugin `{}` build failed", plugin.name()))?;
        }
        plugin_builder.merge_event_bus(self.event_bus);

        // Phase 2: validate cross-plugin invariants before opening any network socket.
        {
            let validate_ctx = plugin_builder.validate_context();
            for plugin in &plugins {
                plugin
                    .validate(&validate_ctx)
                    .with_context(|| format!("plugin `{}` validation failed", plugin.name()))?;
            }
        }

        let (app_info, network_config, extensions, sso_auth, push_router, event_bus, lifecycle) =
            plugin_builder.finish();

        let app_info = Arc::new(app_info);
        let extensions = Arc::new(extensions);
        let sign_timeout = network_config.sign_timeout;
        let shutdown = CancellationToken::new();
        let tasks = TaskTracker::new();
        let event = Arc::new(EventContext::new(
            push_router,
            event_bus,
            extensions.clone(),
            tasks.clone(),
        ));

        let (packet, conn_events) = PacketContext::connect_with(
            app_info.clone(),
            sso_auth.clone(),
            event.clone(),
            network_config,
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

        let bot = Arc::new(Bot {
            event: event.clone(),
            service,
            lifecycle: Arc::new(lifecycle),
            shutdown: shutdown.clone(),
            tasks,
        });
        event.bind_bot(Arc::downgrade(&bot));
        bot.lifecycle.run_start(&bot);
        bot.spawn(supervisor_loop(Arc::downgrade(&bot), conn_events, shutdown));
        Ok(bot)
    }
}

pub struct Bot {
    pub(crate) event: Arc<EventContext>,
    pub(crate) service: Arc<ServiceContext>,
    lifecycle: Arc<LifecycleHooks>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

impl Debug for Bot {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "bot: {}, online: {}", self.uin(), self.is_online())
    }
}

impl Bot {
    pub fn builder(app_info: AppInfo) -> BotBuilder {
        BotBuilder::new(app_info)
    }

    pub fn service(&self) -> &ServiceContext {
        &self.service
    }

    pub(crate) fn service_arc(&self) -> Arc<ServiceContext> {
        self.service.clone()
    }

    pub fn app_info(&self) -> &AppInfo {
        self.service.app_info()
    }

    pub fn extensions(&self) -> &Extensions {
        self.service.extensions()
    }

    /// Spawns a background task tracked by the bot's [`TaskTracker`].
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tasks.spawn(future)
    }

    /// Returns a child [`CancellationToken`] cancelled when the bot shuts down.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    pub(crate) fn cancel_shutdown(&self) {
        self.shutdown.cancel();
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    pub fn emit<E: Event>(&self, event: E) {
        self.event.emit(event);
    }

    pub fn session(&self) -> Option<&Arc<Session>> {
        self.extensions().get::<Arc<Session>>()
    }

    pub(crate) fn require_session(&self) -> anyhow::Result<&Arc<Session>> {
        self.session()
            .ok_or_else(|| anyhow::anyhow!("SessionPlugin is not registered"))
    }

    pub fn session_manager(&self) -> Option<&Arc<SessionManager>> {
        self.extensions().get::<Arc<SessionManager>>()
    }

    pub fn cache(&self) -> Option<&Arc<Cache>> {
        self.extensions().get::<Arc<Cache>>()
    }

    pub(crate) fn require_cache(&self) -> anyhow::Result<&Arc<Cache>> {
        self.cache()
            .ok_or_else(|| anyhow::anyhow!("CachePlugin is not registered"))
    }

    pub fn uid_resolver(&self) -> Option<&Arc<dyn UidResolver>> {
        self.extensions().get::<Arc<dyn UidResolver>>()
    }

    pub(crate) fn resolve_uid_required(&self, uin: i64) -> anyhow::Result<InternedStr> {
        let resolver = self
            .uid_resolver()
            .ok_or_else(|| anyhow::anyhow!("UidResolver is not registered (add CachePlugin or a custom resolver)"))?;
        resolver.resolve_uid_required(uin)
    }

    pub fn highway(&self) -> Option<&Arc<HighwayClient>> {
        self.extensions().get::<Arc<HighwayClient>>()
    }

    pub(crate) fn require_highway(&self) -> anyhow::Result<&Arc<HighwayClient>> {
        self.highway()
            .ok_or_else(|| anyhow::anyhow!("HighwayPlugin is not registered"))
    }

    pub fn uin(&self) -> i64 {
        self.session()
            .map(|s| s.uin())
            .unwrap_or_else(|| self.service.sso_auth().uin)
    }

    pub fn uid(&self) -> String {
        self.session()
            .map(|s| s.uid())
            .unwrap_or_else(|| self.service.sso_auth().uid.clone())
    }

    pub fn can_fast_login(&self) -> bool {
        if let Some(manager) = self.session_manager() {
            manager.can_fast_login()
        } else {
            let auth = self.service.sso_auth();
            !auth.a2.is_empty() && !auth.d2.is_empty()
        }
    }

    pub fn is_online(&self) -> bool {
        self.session_manager()
            .is_some_and(|manager| manager.is_online())
    }

    pub fn set_online(
        &self,
        online: bool,
        #[cfg(feature = "opentelemetry")] reason: Option<String>,
    ) {
        if let Some(manager) = self.session_manager() {
            manager.set_online(
                online,
                #[cfg(feature = "opentelemetry")]
                reason,
            );
        }
    }

    pub(crate) fn set_desired_online(&self, desired: bool) {
        if let Some(manager) = self.session_manager() {
            manager.set_desired_online(desired);
        }
    }

    pub fn friends(&self) -> Arc<FriendCache> {
        self.cache()
            .map(|c| c.friends())
            .unwrap_or_else(|| Arc::new(FriendCache::default()))
    }

    pub fn groups(&self) -> Arc<GroupCache> {
        self.cache()
            .map(|c| c.groups())
            .unwrap_or_else(|| Arc::new(GroupCache::default()))
    }

    pub async fn refresh_friends(&self) -> anyhow::Result<(usize, usize)> {
        self.require_cache()?.refresh_friends(&self.service).await
    }

    pub async fn refresh_group_info(&self) -> anyhow::Result<usize> {
        self.require_cache()?
            .refresh_group_info(&self.service)
            .await
    }

    pub async fn refresh_group_members(&self, group: i64) -> anyhow::Result<usize> {
        self.require_cache()?
            .refresh_group_members(&self.service, group)
            .await
    }

    pub async fn shutdown(&self) {
        self.lifecycle.run_shutdown(self);
        self.shutdown.cancel();
        self.service.packet.shutdown().await;
        self.tasks.close();
        self.tasks.wait().await;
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
                bot.lifecycle.run_disconnected(&bot, generation, &reason);
            }
            ConnEvent::Connected { generation } => {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = bot.lifecycle.run_connected(&bot, generation) => {}
                }
            }
        }
    }
}

impl Drop for Bot {
    fn drop(&mut self) {
        self.lifecycle.run_shutdown(self);
        self.shutdown.cancel();
        self.service.packet.trigger_shutdown();
        self.tasks.close();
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

        assert!(!bot.is_online());
        assert!(!bot.session_manager().unwrap().desired_online());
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
        assert!(!bot.session_manager().unwrap().desired_online());
        assert!(!bot.is_online());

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

            // Conn 2: client must reconnect after alive_timeout.
            let (_socket2, _) = listener.accept().await.unwrap();
            let _ = reconnected_tx.send(());
            time::sleep(Duration::from_millis(100)).await;
        });

        let mut cfg = test_config(addr);
        cfg.alive_interval = Duration::from_millis(40);
        cfg.alive_timeout = Duration::from_millis(80);
        let bot = Bot::builder(test_app_info())
            .sign_provider(Box::new(NoopSign))
            .network_config(cfg)
            .run()
            .await
            .unwrap();

        time::timeout(Duration::from_secs(2), reconnected_rx)
            .await
            .expect("client did not reconnect after alive heartbeat timeout")
            .unwrap();

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn two_phase_plugin_validation_is_order_independent_and_fails_fast() {
        use crate::plugin::{Plugin, PluginBuilder, PluginValidateContext};

        struct MarkerExt;

        struct ConsumerPlugin;
        impl Plugin for ConsumerPlugin {
            fn name(&self) -> &'static str {
                "test.consumer"
            }

            fn build(&self, _app: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }

            fn validate(&self, ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
                if !ctx.extensions().contains::<MarkerExt>() {
                    anyhow::bail!("missing MarkerExt");
                }
                Ok(())
            }
        }

        struct ProviderPlugin;
        impl Plugin for ProviderPlugin {
            fn name(&self) -> &'static str {
                "test.provider"
            }

            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.insert_extension(MarkerExt);
                Ok(())
            }
        }

        // 1. Missing provider must fail fast during validate BEFORE attempting TCP connect.
        let err = Bot::builder(test_app_info())
            .minimal()
            .sign_provider(Box::new(NoopSign))
            .plugin(ConsumerPlugin)
            .network_config(test_config("127.0.0.1:1".to_string()))
            .run()
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("test.consumer"),
            "unexpected error: {err:?}"
        );

        // 2. Consumer registered BEFORE Provider still succeeds because validate runs in phase 2.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            time::sleep(Duration::from_millis(100)).await;
        });

        let bot = Bot::builder(test_app_info())
            .minimal()
            .sign_provider(Box::new(NoopSign))
            .plugin(ConsumerPlugin)
            .plugin(ProviderPlugin)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();
        assert!(bot.extensions().contains::<MarkerExt>());

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn minimal_runtime_merges_apps_overrides_push_route_and_drains_tasks_on_shutdown() {
        use std::sync::atomic::AtomicBool;

        use crate::{
            event::Event,
            plugin::{Plugin, PluginBuilder},
        };

        #[derive(Debug, Clone)]
        struct CustomPushEvent(String);

        impl Event for CustomPushEvent {
            const NAME: &'static str = "custom_push";
        }

        struct InitialPushPlugin;
        impl Plugin for InitialPushPlugin {
            fn name(&self) -> &'static str {
                "test.push_v1"
            }

            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.push_router().register_fn("Test.CustomPush", |ctx| {
                    ctx.emit(CustomPushEvent("v1".to_string()));
                    Ok(())
                });
                Ok(())
            }
        }

        struct OverridePushPlugin;
        impl Plugin for OverridePushPlugin {
            fn name(&self) -> &'static str {
                "test.push_v2"
            }

            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.push_router().register_fn("Test.CustomPush", |ctx| {
                    let body = String::from_utf8_lossy(&ctx.packet.data).into_owned();
                    ctx.emit(CustomPushEvent(format!("v2:{body}")));
                    Ok(())
                });
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);
            framed
                .send(Packet(encode_server_sso_frame(
                    0,
                    "Test.CustomPush",
                    b"hello",
                )))
                .await
                .unwrap();
            let _ = framed.next().await;
        });

        let (tx1, mut rx1) = mpsc::unbounded_channel();
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let slow_handler_finished = Arc::new(AtomicBool::new(false));
        let slow_flag = slow_handler_finished.clone();
        let slow_started = Arc::new(Notify::new());
        let slow_started_cb = slow_started.clone();

        let app1 = App::new().on::<CustomPushEvent, _, _, anyhow::Error>(move |_, ev| {
            let tx = tx1.clone();
            async move {
                let _ = tx.send(ev.0);
                Ok(())
            }
        });
        let app2 = App::new().on::<CustomPushEvent, _, _, anyhow::Error>(move |_, ev| {
            let tx = tx2.clone();
            let slow_flag = slow_flag.clone();
            let slow_started = slow_started_cb.clone();
            async move {
                slow_started.notify_one();
                time::sleep(Duration::from_millis(60)).await;
                slow_flag.store(true, Ordering::SeqCst);
                let _ = tx.send(ev.0);
                Ok(())
            }
        });

        let bot = Bot::builder(test_app_info())
            .minimal()
            .sign_provider(Box::new(NoopSign))
            .plugin(InitialPushPlugin)
            .plugin(OverridePushPlugin)
            .app(app1)
            .app(app2)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        assert_eq!(
            time::timeout(Duration::from_secs(1), rx1.recv())
                .await
                .unwrap()
                .unwrap(),
            "v2:hello"
        );
        slow_started.notified().await;

        // shutdown() must wait for the in-flight EventBus task tracked by TaskTracker.
        bot.shutdown().await;
        assert!(
            slow_handler_finished.load(Ordering::SeqCst),
            "shutdown must drain tracked event tasks before returning"
        );
        assert_eq!(rx2.try_recv().unwrap(), "v2:hello");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn custom_uid_resolver_decouples_private_message_from_cache_plugin() {
        use koura_proto::message::v2::{PbSendMsgReq, PbSendMsgResp};

        use crate::{
            message::MessageChain,
            plugin::{CachePlugin, Plugin, PluginBuilder, StandardPlugins, UidResolver},
            utils::InternedStr,
        };

        struct StaticUidResolver;
        impl UidResolver for StaticUidResolver {
            fn resolve_uid(&self, uin: i64) -> Option<InternedStr> {
                (uin == 10001).then(|| InternedStr::new("u_static_10001".to_string()))
            }

            fn resolve_uin(&self, uid: &str) -> Option<i64> {
                (uid == "u_static_10001").then_some(10001)
            }
        }

        struct StaticResolverPlugin;
        impl Plugin for StaticResolverPlugin {
            fn name(&self) -> &'static str {
                "test.static_uid_resolver"
            }

            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let resolver: Arc<dyn UidResolver> = Arc::new(StaticUidResolver);
                app.insert_extension(resolver);
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let session = test_session_with_sigs();
        let d2_key = session.wlogin_sigs.load().d2_key;

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);
            let p = framed.next().await.unwrap().unwrap();
            let (seq, cmd, body) = decode_client_sso_frame(p.0, &d2_key).unwrap();
            assert_eq!(cmd, "MessageSvc.PbSendMsg");
            let req = PbSendMsgReq::decode(body).unwrap();
            let c2c = req.routing_head.unwrap().c2_c.unwrap();
            assert_eq!(c2c.peer_uin, Some(10001));
            assert_eq!(c2c.peer_uid.as_deref(), Some("u_static_10001"));

            let resp = PbSendMsgResp {
                client_sequence: Some(777),
                ..Default::default()
            }
            .encode_to_vec();
            framed
                .send(Packet(encode_server_sso_frame(seq, &cmd, &resp)))
                .await
                .unwrap();
            let _ = framed.next().await;
        });

        let bot = Bot::builder(test_app_info())
            .session(session)
            .sign_provider(Box::new(NoopSign))
            .plugins(StandardPlugins::new().disable::<CachePlugin>())
            .plugin(StaticResolverPlugin)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        assert!(bot.cache().is_none(), "CachePlugin should be disabled");
        let seq = bot
            .send_private_message(10001, MessageChain::new().text("hi"))
            .await
            .unwrap();
        assert_eq!(seq, 777);

        bot.shutdown().await;
        server.await.unwrap();
    }
}
