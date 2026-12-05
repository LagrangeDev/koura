mod cache;
mod heartbeat;
mod highway;
mod message;
mod session;

use std::{
    any::TypeId,
    fmt::Debug,
    future::Future,
    pin::Pin,
    sync::Arc,
};

use arc_swap::ArcSwap;

pub use cache::{CachePlugin, UidResolver};
pub use heartbeat::HeartbeatPlugin;
pub use highway::HighwayPlugin;
pub use message::MessagePlugin;
pub use session::{SessionManager, SessionPlugin};

use crate::{
    common::{AppInfo, Bot, Extensions, NetworkConfig, SsoAuth, packet::DisconnectReason},
    event::{Event, EventBus, PushRouter},
};

type StartHook = Arc<dyn Fn(&Arc<Bot>) + Send + Sync>;
type ConnectedHook =
    Arc<dyn Fn(Arc<Bot>, u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
type DisconnectedHook = Arc<dyn Fn(&Arc<Bot>, u64, &DisconnectReason) + Send + Sync>;
type ShutdownHook = Arc<dyn Fn(&Bot) + Send + Sync>;

#[derive(Default)]
pub(crate) struct LifecycleHooks {
    start: Vec<StartHook>,
    connected: Vec<ConnectedHook>,
    disconnected: Vec<DisconnectedHook>,
    shutdown: Vec<ShutdownHook>,
}

impl LifecycleHooks {
    pub(crate) fn run_start(&self, bot: &Arc<Bot>) {
        for hook in &self.start {
            hook(bot);
        }
    }

    pub(crate) async fn run_connected(&self, bot: &Arc<Bot>, generation: u64) {
        for hook in &self.connected {
            hook(bot.clone(), generation).await;
        }
    }

    pub(crate) fn run_disconnected(
        &self,
        bot: &Arc<Bot>,
        generation: u64,
        reason: &DisconnectReason,
    ) {
        for hook in &self.disconnected {
            hook(bot, generation, reason);
        }
    }

    pub(crate) fn run_shutdown(&self, bot: &Bot) {
        for hook in &self.shutdown {
            hook(bot);
        }
    }
}

/// Two-phase plugin contract for extending a [`Bot`] runtime.
///
/// 1. [`Plugin::build`] registers extensions, push handlers, event handlers, and lifecycle hooks.
/// 2. [`Plugin::validate`] runs after all plugins finish `build`, allowing order-independent
///    dependency verification before any network connection is established.
pub trait Plugin: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()>;

    fn validate(&self, _ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Mutable build-time context passed to [`Plugin::build`].
pub struct PluginBuilder {
    app_info: AppInfo,
    network_config: NetworkConfig,
    extensions: Extensions,
    sso_auth: Option<Arc<ArcSwap<SsoAuth>>>,
    push_router: PushRouter,
    event_bus: EventBus,
    lifecycle: LifecycleHooks,
}

impl PluginBuilder {
    pub(crate) fn new(app_info: AppInfo, network_config: NetworkConfig) -> Self {
        Self {
            app_info,
            network_config,
            extensions: Extensions::new(),
            sso_auth: None,
            push_router: PushRouter::new(),
            event_bus: EventBus::new(),
            lifecycle: LifecycleHooks::default(),
        }
    }

    pub fn app_info(&self) -> &AppInfo {
        &self.app_info
    }

    pub fn network_config(&self) -> &NetworkConfig {
        &self.network_config
    }

    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.extensions
    }

    pub fn insert_extension<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.extensions.insert(value)
    }

    pub fn set_sso_auth(&mut self, auth: Arc<ArcSwap<SsoAuth>>) {
        self.sso_auth = Some(auth);
    }

    pub fn push_router(&mut self) -> &mut PushRouter {
        &mut self.push_router
    }

    pub fn on_event<E, F, Fut, Err>(&mut self, f: F)
    where
        E: Event,
        F: Fn(Arc<Bot>, E) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Err>> + Send + 'static,
        Err: Debug,
    {
        self.event_bus.register::<E, F, Fut, Err>(f);
    }

    pub fn merge_event_bus(&mut self, bus: EventBus) {
        self.event_bus.merge(bus);
    }

    pub fn on_start<F>(&mut self, hook: F)
    where
        F: Fn(&Arc<Bot>) + Send + Sync + 'static,
    {
        self.lifecycle.start.push(Arc::new(hook));
    }

    pub fn on_connected<F, Fut>(&mut self, hook: F)
    where
        F: Fn(Arc<Bot>, u64) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.lifecycle
            .connected
            .push(Arc::new(move |bot, generation| Box::pin(hook(bot, generation))));
    }

    pub(crate) fn on_disconnected<F>(&mut self, hook: F)
    where
        F: Fn(&Arc<Bot>, u64, &DisconnectReason) + Send + Sync + 'static,
    {
        self.lifecycle.disconnected.push(Arc::new(hook));
    }

    pub fn on_shutdown<F>(&mut self, hook: F)
    where
        F: Fn(&Bot) + Send + Sync + 'static,
    {
        self.lifecycle.shutdown.push(Arc::new(hook));
    }

    pub(crate) fn validate_context(&self) -> PluginValidateContext<'_> {
        PluginValidateContext {
            app_info: &self.app_info,
            extensions: &self.extensions,
            push_router: &self.push_router,
        }
    }

    pub(crate) fn finish(
        self,
    ) -> (
        AppInfo,
        NetworkConfig,
        Extensions,
        Arc<ArcSwap<SsoAuth>>,
        PushRouter,
        EventBus,
        LifecycleHooks,
    ) {
        let sso_auth = self
            .sso_auth
            .unwrap_or_else(|| Arc::new(ArcSwap::from_pointee(SsoAuth::default())));
        (
            self.app_info,
            self.network_config,
            self.extensions,
            sso_auth,
            self.push_router,
            self.event_bus,
            self.lifecycle,
        )
    }
}

/// Read-only context passed to [`Plugin::validate`] after all plugins finish `build`.
pub struct PluginValidateContext<'a> {
    app_info: &'a AppInfo,
    extensions: &'a Extensions,
    push_router: &'a PushRouter,
}

impl<'a> PluginValidateContext<'a> {
    pub fn app_info(&self) -> &AppInfo {
        self.app_info
    }

    pub fn extensions(&self) -> &Extensions {
        self.extensions
    }

    pub fn push_router(&self) -> &PushRouter {
        self.push_router
    }
}

/// A composable collection of plugins that can be selectively customized or disabled.
pub trait PluginGroup {
    fn build(self) -> PluginGroupBuilder;
}

#[derive(Default)]
pub struct PluginGroupBuilder {
    entries: Vec<(TypeId, Option<Box<dyn Plugin>>)>,
}

impl PluginGroupBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set<P: Plugin>(mut self, plugin: P) -> Self {
        let id = TypeId::of::<P>();
        if let Some((_, slot)) = self.entries.iter_mut().find(|(tid, _)| *tid == id) {
            *slot = Some(Box::new(plugin));
        } else {
            self.entries.push((id, Some(Box::new(plugin))));
        }
        self
    }

    pub fn disable<P: Plugin>(mut self) -> Self {
        let id = TypeId::of::<P>();
        if let Some((_, slot)) = self.entries.iter_mut().find(|(tid, _)| *tid == id) {
            *slot = None;
        }
        self
    }

    pub(crate) fn add_boxed(&mut self, id: TypeId, plugin: Box<dyn Plugin>) {
        if let Some((_, slot)) = self.entries.iter_mut().find(|(tid, _)| *tid == id) {
            *slot = Some(plugin);
        } else {
            self.entries.push((id, Some(plugin)));
        }
    }

    pub(crate) fn into_entries(self) -> Vec<(TypeId, Box<dyn Plugin>)> {
        self.entries
            .into_iter()
            .filter_map(|(id, plugin)| plugin.map(|p| (id, p)))
            .collect()
    }

    pub(crate) fn into_plugins(self) -> Vec<Box<dyn Plugin>> {
        self.entries
            .into_iter()
            .filter_map(|(_, plugin)| plugin)
            .collect()
    }
}

/// Standard battery-included plugins for an NTQQ [`Bot`]:
/// `SessionPlugin`, `CachePlugin`, `HighwayPlugin`, `MessagePlugin`, and `HeartbeatPlugin`.
pub struct StandardPlugins {
    builder: PluginGroupBuilder,
}

impl Default for StandardPlugins {
    fn default() -> Self {
        Self::new()
    }
}

impl StandardPlugins {
    pub fn new() -> Self {
        let builder = PluginGroupBuilder::new()
            .set(SessionPlugin::default())
            .set(CachePlugin)
            .set(HighwayPlugin::default())
            .set(MessagePlugin)
            .set(HeartbeatPlugin::default());
        Self { builder }
    }

    pub fn set<P: Plugin>(mut self, plugin: P) -> Self {
        self.builder = self.builder.set(plugin);
        self
    }

    pub fn disable<P: Plugin>(mut self) -> Self {
        self.builder = self.builder.disable::<P>();
        self
    }
}

impl PluginGroup for StandardPlugins {
    fn build(self) -> PluginGroupBuilder {
        self.builder
    }
}
