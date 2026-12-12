mod app;

use std::{
    any::TypeId,
    fmt::{Debug, Formatter},
    future::Future,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

pub use app::{App, Context};
use koura_types::{AppInfo, DeviceInfo, Event, InternedStr};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    ConnEvent, DisconnectReason, EventBus, Extensions, NetworkConfig, Plugin, PluginGroup,
    PluginGroupBuilder, ServiceContext, Sign, UidResolver,
    event::EventContext,
    packet::PacketContext,
    plugin::{LifecycleHooks, build_plugins},
};

pub struct BotBuilder {
    app_info: AppInfo,
    device_info: DeviceInfo,
    sign_provider: Option<Box<dyn Sign>>,
    event_bus: EventBus,
    network_config: NetworkConfig,
    extensions: Extensions,
    plugin_groups: Vec<PluginGroupBuilder>,
    plugins: Vec<(TypeId, Box<dyn Plugin>)>,
}

impl BotBuilder {
    pub fn new(app_info: AppInfo, device_info: DeviceInfo) -> Self {
        Self {
            app_info,
            device_info,
            sign_provider: None,
            event_bus: EventBus::new(),
            network_config: NetworkConfig::default(),
            extensions: Extensions::new(),
            plugin_groups: Vec::new(),
            plugins: Vec::new(),
        }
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

    /// Adds a plugin (replacing any previous plugin of the same concrete type).
    pub fn plugin<P: Plugin>(mut self, plugin: P) -> Self {
        self.plugins.push((TypeId::of::<P>(), Box::new(plugin)));
        self
    }

    /// Adds a [`PluginGroup`].
    pub fn plugins<G: PluginGroup>(mut self, group: G) -> Self {
        self.plugin_groups.push(group.build());
        self
    }

    fn assemble_plugins(
        plugin_groups: Vec<PluginGroupBuilder>,
        plugins: Vec<(TypeId, Box<dyn Plugin>)>,
    ) -> Vec<(TypeId, Box<dyn Plugin>)> {
        let mut group_builder = PluginGroupBuilder::new();
        for group in plugin_groups {
            for (id, plugin) in group.into_entries() {
                group_builder.add_boxed(id, plugin);
            }
        }
        for (id, plugin) in plugins {
            group_builder.add_boxed(id, plugin);
        }
        group_builder.into_entries()
    }

    /// Resolves plugin dependencies and runs `build`, `finish`, and `validate` without opening a
    /// network connection. Returns the resolved plugin execution order.
    pub fn validate_plugins(self) -> anyhow::Result<Vec<&'static str>> {
        let entries = Self::assemble_plugins(self.plugin_groups, self.plugins);
        let (_, order) = build_plugins(
            self.app_info,
            self.device_info,
            self.network_config,
            self.extensions,
            self.event_bus,
            entries,
        )?;
        Ok(order)
    }

    pub async fn run(self) -> anyhow::Result<Arc<Bot>> {
        let sign_provider = self
            .sign_provider
            .ok_or_else(|| anyhow::anyhow!("sign provider not configured"))?;

        let entries = Self::assemble_plugins(self.plugin_groups, self.plugins);
        let (plugin_builder, _) = build_plugins(
            self.app_info,
            self.device_info,
            self.network_config,
            self.extensions,
            self.event_bus,
            entries,
        )?;

        let (
            app_info,
            device_info,
            network_config,
            extensions,
            sso_auth,
            push_router,
            event_bus,
            lifecycle,
        ) = plugin_builder.finish();

        let app_info = Arc::new(app_info);
        let device_info = Arc::new(device_info);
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
            device_info.clone(),
            sso_auth.clone(),
            event.clone(),
            network_config,
        )
        .await?;
        let service = Arc::new(ServiceContext::new(
            app_info,
            device_info,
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
            shutdown_ran: AtomicBool::new(false),
            tasks,
        });
        event.bind_bot(Arc::downgrade(&bot));
        bot.lifecycle.run_start(&bot);
        bot.spawn(supervisor_loop(Arc::downgrade(&bot), conn_events, shutdown));
        Ok(bot)
    }
}

pub struct Bot {
    event: Arc<EventContext>,
    service: Arc<ServiceContext>,
    lifecycle: Arc<LifecycleHooks>,
    shutdown: CancellationToken,
    shutdown_ran: AtomicBool,
    tasks: TaskTracker,
}

impl Debug for Bot {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bot")
            .field("uin", &self.uin())
            .field("conn_state", &self.service.conn_state())
            .finish()
    }
}

impl Bot {
    pub fn builder(app_info: AppInfo, device_info: DeviceInfo) -> BotBuilder {
        BotBuilder::new(app_info, device_info)
    }

    pub fn service(&self) -> &ServiceContext {
        &self.service
    }

    pub fn service_arc(&self) -> Arc<ServiceContext> {
        self.service.clone()
    }

    pub fn app_info(&self) -> &AppInfo {
        self.service.app_info()
    }

    pub fn device_info(&self) -> &DeviceInfo {
        self.service.device_info()
    }

    pub fn extensions(&self) -> &Extensions {
        self.service.extensions()
    }

    pub fn uin(&self) -> i64 {
        self.service.sso_auth().uin
    }

    pub fn uid(&self) -> String {
        self.service.sso_auth().uid.clone()
    }

    pub fn uid_resolver(&self) -> Option<&Arc<dyn UidResolver>> {
        self.extensions().get::<Arc<dyn UidResolver>>()
    }

    pub fn resolve_uid_required(&self, uin: i64) -> anyhow::Result<InternedStr> {
        let resolver = self.uid_resolver().ok_or_else(|| {
            anyhow::anyhow!("UidResolver is not registered (add CachePlugin or a custom resolver)")
        })?;
        resolver.resolve_uid_required(uin)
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

    /// Signals shutdown non-blockingly (used by plugins such as server-kick handling).
    pub fn request_shutdown(&self) {
        self.service.trigger_shutdown();
        self.shutdown.cancel();
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    pub fn emit<E: Event>(&self, event: E) {
        self.event.emit(event);
    }

    fn run_shutdown_hooks_once(&self) {
        if !self.shutdown_ran.swap(true, Ordering::SeqCst) {
            self.lifecycle.run_shutdown(self);
        }
    }

    pub async fn shutdown(&self) {
        self.run_shutdown_hooks_once();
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
        self.run_shutdown_hooks_once();
        self.shutdown.cancel();
        self.service.packet.trigger_shutdown();
        self.tasks.close();
    }
}

