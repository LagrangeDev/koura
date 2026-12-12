mod deps;

use std::{any::TypeId, fmt::Debug, future::Future, pin::Pin, sync::Arc};

use ahash::AHashSet;
use anyhow::Context as _;
use arc_swap::ArcSwap;
use deps::resolve_plugin_order;
pub use deps::{PluginDependencyError, PluginDeps, TypeKey};
use koura_types::{AppInfo, DeviceInfo, Event, InternedStr};

use crate::{Bot, DisconnectReason, EventBus, Extensions, NetworkConfig, PushRouter, SsoAuth};

/// Resolves between QQ `uin` and NT `uid` without coupling callers to a specific cache backend.
pub trait UidResolver: Send + Sync + 'static {
    fn resolve_uid(&self, uin: i64) -> Option<InternedStr>;
    fn resolve_uin(&self, uid: &str) -> Option<i64>;

    fn resolve_uid_required(&self, uin: i64) -> anyhow::Result<InternedStr> {
        self.resolve_uid(uin)
            .ok_or_else(|| anyhow::anyhow!("not found uid for {uin}"))
    }
}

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
        for hook in self.disconnected.iter().rev() {
            hook(bot, generation, reason);
        }
    }

    pub(crate) fn run_shutdown(&self, bot: &Bot) {
        for hook in self.shutdown.iter().rev() {
            hook(bot);
        }
    }
}

/// Multi-phase plugin contract for extending a [`Bot`] runtime.
///
/// 1. [`Plugin::declare`] registers provided extension capabilities and dependencies so
///    [`crate::BotBuilder`] can resolve a deterministic topological build order.
/// 2. [`Plugin::build`] registers extensions, push handlers, event handlers, and lifecycle hooks
///    in dependency order.
/// 3. [`Plugin::finish`] runs after all plugins finish `build`, allowing host plugins to finalize
///    registries or cross-plugin wiring.
/// 4. [`Plugin::validate`] runs read-only invariant checks before any network connection opens.
pub trait Plugin: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    fn declare(&self, _deps: &mut PluginDeps) {}

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()>;

    fn finish(&self, _app: &mut PluginBuilder) -> anyhow::Result<()> {
        Ok(())
    }

    fn validate(&self, _ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Mutable build-time context passed to [`Plugin::build`] and [`Plugin::finish`].
pub struct PluginBuilder {
    app_info: AppInfo,
    device_info: DeviceInfo,
    network_config: NetworkConfig,
    extensions: Extensions,
    registered_plugins: AHashSet<TypeId>,
    sso_auth: Option<Arc<ArcSwap<SsoAuth>>>,
    push_router: PushRouter,
    event_bus: EventBus,
    lifecycle: LifecycleHooks,
}

impl PluginBuilder {
    pub(crate) fn new(
        app_info: AppInfo,
        device_info: DeviceInfo,
        network_config: NetworkConfig,
        registered_plugins: AHashSet<TypeId>,
    ) -> Self {
        Self {
            app_info,
            device_info,
            network_config,
            extensions: Extensions::new(),
            registered_plugins,
            sso_auth: None,
            push_router: PushRouter::new(),
            event_bus: EventBus::new(),
            lifecycle: LifecycleHooks::default(),
        }
    }

    pub fn app_info(&self) -> &AppInfo {
        &self.app_info
    }

    pub fn device_info(&self) -> &DeviceInfo {
        &self.device_info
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

    pub fn require_extension<T: Send + Sync + 'static>(&self) -> anyhow::Result<&T> {
        self.extensions.require::<T>()
    }

    pub fn require_extension_mut<T: Send + Sync + 'static>(&mut self) -> anyhow::Result<&mut T> {
        self.extensions.require_mut::<T>()
    }

    pub fn has_plugin<P: Plugin>(&self) -> bool {
        self.registered_plugins.contains(&TypeId::of::<P>())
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
            .push(Arc::new(move |bot, generation| {
                Box::pin(hook(bot, generation))
            }));
    }

    pub fn on_disconnected<F>(&mut self, hook: F)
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
            device_info: &self.device_info,
            extensions: &self.extensions,
            push_router: &self.push_router,
            registered_plugins: &self.registered_plugins,
        }
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn finish(
        self,
    ) -> (
        AppInfo,
        DeviceInfo,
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
            self.device_info,
            self.network_config,
            self.extensions,
            sso_auth,
            self.push_router,
            self.event_bus,
            self.lifecycle,
        )
    }
}

/// Read-only context passed to [`Plugin::validate`] after all plugins finish `build` and `finish`.
pub struct PluginValidateContext<'a> {
    app_info: &'a AppInfo,
    device_info: &'a DeviceInfo,
    extensions: &'a Extensions,
    push_router: &'a PushRouter,
    registered_plugins: &'a AHashSet<TypeId>,
}

impl<'a> PluginValidateContext<'a> {
    pub fn app_info(&self) -> &AppInfo {
        self.app_info
    }

    pub fn device_info(&self) -> &DeviceInfo {
        self.device_info
    }

    pub fn extensions(&self) -> &Extensions {
        self.extensions
    }

    pub fn push_router(&self) -> &PushRouter {
        self.push_router
    }

    pub fn has_plugin<P: Plugin>(&self) -> bool {
        self.registered_plugins.contains(&TypeId::of::<P>())
    }

    pub fn require_plugin<P: Plugin>(&self) -> anyhow::Result<()> {
        if self.has_plugin::<P>() {
            Ok(())
        } else {
            anyhow::bail!("plugin `{}` is not registered", std::any::type_name::<P>())
        }
    }

    pub fn require_extension<T: Send + Sync + 'static>(&self) -> anyhow::Result<&T> {
        self.extensions.require::<T>()
    }
}

/// Resolves plugin dependencies, executes `build` -> `finish` -> `validate`, and returns the
/// populated [`PluginBuilder`] along with the resolved plugin names in execution order.
pub(crate) fn build_plugins(
    app_info: AppInfo,
    device_info: DeviceInfo,
    network_config: NetworkConfig,
    initial_extensions: Extensions,
    user_event_bus: EventBus,
    entries: Vec<(TypeId, Box<dyn Plugin>)>,
) -> anyhow::Result<(PluginBuilder, Vec<&'static str>)> {
    let resolved = resolve_plugin_order(entries, &initial_extensions)?;
    let registered_plugins: AHashSet<TypeId> = resolved.iter().map(|p| p.type_id).collect();
    let order: Vec<&'static str> = resolved.iter().map(|p| p.plugin.name()).collect();

    let mut plugin_builder =
        PluginBuilder::new(app_info, device_info, network_config, registered_plugins);
    plugin_builder.extensions_mut().extend(initial_extensions);

    // Phase 1: build all plugins in topological dependency order and verify declared `provides`.
    for entry in &resolved {
        entry
            .plugin
            .build(&mut plugin_builder)
            .with_context(|| format!("plugin `{}` build failed", entry.plugin.name()))?;

        for ext in &entry.provides {
            if !plugin_builder.extensions().contains_type_id(ext.type_id) {
                return Err(PluginDependencyError::DeclaredExtensionNotInserted {
                    plugin: entry.plugin.name(),
                    extension: ext.type_name,
                }
                .into());
            }
        }
    }

    plugin_builder.merge_event_bus(user_event_bus);

    // Phase 2: finish cross-plugin wiring after all `build` phases complete.
    for entry in &resolved {
        entry
            .plugin
            .finish(&mut plugin_builder)
            .with_context(|| format!("plugin `{}` finish failed", entry.plugin.name()))?;
    }

    // Phase 3: validate cross-plugin invariants before opening any network socket.
    {
        let validate_ctx = plugin_builder.validate_context();
        for entry in &resolved {
            entry
                .plugin
                .validate(&validate_ctx)
                .with_context(|| format!("plugin `{}` validation failed", entry.plugin.name()))?;
        }
    }

    Ok((plugin_builder, order))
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
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use bytes::Bytes;
    use koura_types::{AppInfo, DeviceInfo, Protocol, Sig, WtLoginSdkInfo};

    use super::*;
    use crate::Bot;

    fn test_app_info() -> AppInfo {
        AppInfo {
            current_version: "1.0.0".into(),
            pt_version: "2.0.0".into(),
            sso_version: 23,
            package_name: "test.pkg".into(),
            apk_signature_md5: Bytes::new(),
            sdk_info: WtLoginSdkInfo {
                sdk_build_time: 0,
                sdk_version: "0.0.1".into(),
                misc_bitmap: 0,
                sub_sigmap: 0,
                main_sigmap: Sig::empty(),
            },
            app_id: 1,
            sub_app_id: 1,
            qua: "TEST".into(),
            app_client_version: 1,
            protocol: Protocol::MACOS,
        }
    }

    fn test_device_info() -> DeviceInfo {
        DeviceInfo::random("Test", "", "", "test")
    }

    #[derive(Clone, Default)]
    struct Trace(Arc<Mutex<Vec<&'static str>>>);

    impl Trace {
        fn push(&self, label: &'static str) {
            self.0.lock().unwrap().push(label);
        }

        fn snapshot(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    #[test]
    fn preserves_registration_order_when_no_dependencies() {
        struct P1(Trace);
        struct P2(Trace);
        struct P3(Trace);

        impl Plugin for P1 {
            fn name(&self) -> &'static str {
                "p1"
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                self.0.push("p1");
                Ok(())
            }
        }
        impl Plugin for P2 {
            fn name(&self) -> &'static str {
                "p2"
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                self.0.push("p2");
                Ok(())
            }
        }
        impl Plugin for P3 {
            fn name(&self) -> &'static str {
                "p3"
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                self.0.push("p3");
                Ok(())
            }
        }

        let trace = Trace::default();
        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(P1(trace.clone()))
            .plugin(P2(trace.clone()))
            .plugin(P3(trace.clone()))
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["p1", "p2", "p3"]);
        assert_eq!(trace.snapshot(), vec!["p1", "p2", "p3"]);
    }

    #[test]
    fn reorders_out_of_order_plugin_dependency_and_shares_extension_in_build() {
        struct ConfigA(u32);
        struct PluginA(Trace);
        struct PluginB(Trace);

        impl Plugin for PluginA {
            fn name(&self) -> &'static str {
                "a"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<ConfigA>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                self.0.push("build:a");
                app.insert_extension(ConfigA(42));
                Ok(())
            }
        }

        impl Plugin for PluginB {
            fn name(&self) -> &'static str {
                "b"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<PluginA>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                self.0.push("build:b");
                assert!(app.has_plugin::<PluginA>());
                let cfg = app.require_extension::<ConfigA>()?;
                assert_eq!(cfg.0, 42);
                Ok(())
            }
            fn validate(&self, ctx: &PluginValidateContext<'_>) -> anyhow::Result<()> {
                ctx.require_plugin::<PluginA>()?;
                assert_eq!(ctx.require_extension::<ConfigA>()?.0, 42);
                Ok(())
            }
        }

        let trace = Trace::default();
        // Intentionally register B before A.
        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(PluginB(trace.clone()))
            .plugin(PluginA(trace.clone()))
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["a", "b"]);
        assert_eq!(trace.snapshot(), vec!["build:a", "build:b"]);
    }

    #[test]
    fn capability_dependency_decouples_from_concrete_provider() {
        trait Greeter: Send + Sync + 'static {
            fn greet(&self) -> &'static str;
        }
        struct CustomGreeter;
        impl Greeter for CustomGreeter {
            fn greet(&self) -> &'static str {
                "hi"
            }
        }

        struct CustomGreeterPlugin;
        impl Plugin for CustomGreeterPlugin {
            fn name(&self) -> &'static str {
                "custom_greeter"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<Arc<dyn Greeter>>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let g: Arc<dyn Greeter> = Arc::new(CustomGreeter);
                app.insert_extension(g);
                Ok(())
            }
        }

        struct ConsumerPlugin;
        impl Plugin for ConsumerPlugin {
            fn name(&self) -> &'static str {
                "consumer"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<Arc<dyn Greeter>>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let g = app.require_extension::<Arc<dyn Greeter>>()?;
                assert_eq!(g.greet(), "hi");
                Ok(())
            }
        }

        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(ConsumerPlugin)
            .plugin(CustomGreeterPlugin)
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["custom_greeter", "consumer"]);
    }

    #[test]
    fn preexisting_bot_builder_extension_satisfies_requires_extension() {
        struct Preloaded(u64);
        struct Consumer;

        impl Plugin for Consumer {
            fn name(&self) -> &'static str {
                "consumer"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<Preloaded>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                assert_eq!(app.require_extension::<Preloaded>()?.0, 99);
                Ok(())
            }
        }

        let order = Bot::builder(test_app_info(), test_device_info())
            .extension(Preloaded(99))
            .plugin(Consumer)
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["consumer"]);
    }

    #[test]
    fn missing_plugin_and_missing_extension_fail_fast() {
        struct MissingTarget;
        impl Plugin for MissingTarget {
            fn name(&self) -> &'static str {
                "missing_target"
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        struct NeedsPlugin;
        impl Plugin for NeedsPlugin {
            fn name(&self) -> &'static str {
                "needs_plugin"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<MissingTarget>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        struct MissingExt;
        struct NeedsExt;
        impl Plugin for NeedsExt {
            fn name(&self) -> &'static str {
                "needs_ext"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<MissingExt>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let err = Bot::builder(test_app_info(), test_device_info())
            .plugin(NeedsPlugin)
            .validate_plugins()
            .unwrap_err();
        let dep_err = err.downcast_ref::<PluginDependencyError>().unwrap();
        assert!(matches!(
            dep_err,
            PluginDependencyError::MissingPlugin {
                plugin: "needs_plugin",
                ..
            }
        ));

        let err = Bot::builder(test_app_info(), test_device_info())
            .plugin(NeedsExt)
            .validate_plugins()
            .unwrap_err();
        let dep_err = err.downcast_ref::<PluginDependencyError>().unwrap();
        assert!(matches!(
            dep_err,
            PluginDependencyError::MissingExtension {
                plugin: "needs_ext",
                ..
            }
        ));
    }

    #[test]
    fn soft_after_dependencies_order_when_present_and_succeed_when_absent() {
        struct Cap;
        struct Provider;
        struct SoftConsumer;

        impl Plugin for Provider {
            fn name(&self) -> &'static str {
                "provider"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<Cap>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.insert_extension(Cap);
                Ok(())
            }
        }

        impl Plugin for SoftConsumer {
            fn name(&self) -> &'static str {
                "soft_consumer"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.after_extension::<Cap>().after_plugin::<Provider>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        // Absent: still succeeds.
        let order_absent = Bot::builder(test_app_info(), test_device_info())
            .plugin(SoftConsumer)
            .validate_plugins()
            .unwrap();
        assert_eq!(order_absent, vec!["soft_consumer"]);

        // Present (even registered after): reordered so provider builds first.
        let order_present = Bot::builder(test_app_info(), test_device_info())
            .plugin(SoftConsumer)
            .plugin(Provider)
            .validate_plugins()
            .unwrap();
        assert_eq!(order_present, vec!["provider", "soft_consumer"]);
    }

    #[test]
    fn detects_cycles_and_self_dependency() {
        struct A;
        struct B;
        struct C;

        impl Plugin for A {
            fn name(&self) -> &'static str {
                "a"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<B>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }
        impl Plugin for B {
            fn name(&self) -> &'static str {
                "b"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<C>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }
        impl Plugin for C {
            fn name(&self) -> &'static str {
                "c"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<A>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let err = Bot::builder(test_app_info(), test_device_info())
            .plugin(A)
            .plugin(B)
            .plugin(C)
            .validate_plugins()
            .unwrap_err();
        let dep_err = err.downcast_ref::<PluginDependencyError>().unwrap();
        match dep_err {
            PluginDependencyError::CyclicDependency { cycle } => {
                assert_eq!(cycle, &vec!["a", "b", "c", "a"]);
            }
            other => panic!("expected CyclicDependency, got {other:?}"),
        }

        struct SelfDep;
        impl Plugin for SelfDep {
            fn name(&self) -> &'static str {
                "self_dep"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_plugin::<SelfDep>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let err = Bot::builder(test_app_info(), test_device_info())
            .plugin(SelfDep)
            .validate_plugins()
            .unwrap_err();
        let dep_err = err.downcast_ref::<PluginDependencyError>().unwrap();
        assert!(matches!(
            dep_err,
            PluginDependencyError::SelfDependency {
                plugin: "self_dep",
                ..
            }
        ));
    }

    #[test]
    fn fails_when_declared_provides_not_inserted_in_build() {
        struct GhostCap;
        struct LiarPlugin;

        impl Plugin for LiarPlugin {
            fn name(&self) -> &'static str {
                "liar"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<GhostCap>();
            }
            fn build(&self, _: &mut PluginBuilder) -> anyhow::Result<()> {
                // Forgot to insert GhostCap!
                Ok(())
            }
        }

        let err = Bot::builder(test_app_info(), test_device_info())
            .plugin(LiarPlugin)
            .validate_plugins()
            .unwrap_err();
        let dep_err = err.downcast_ref::<PluginDependencyError>().unwrap();
        assert!(matches!(
            dep_err,
            PluginDependencyError::DeclaredExtensionNotInserted { plugin: "liar", .. }
        ));
    }

    #[test]
    fn duplicate_extension_provider_warns_and_consumer_waits_for_both() {
        struct Cap(&'static str);
        struct First;
        struct Override;
        struct Consumer;

        impl Plugin for First {
            fn name(&self) -> &'static str {
                "first"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<Cap>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.insert_extension(Cap("first"));
                Ok(())
            }
        }
        impl Plugin for Override {
            fn name(&self) -> &'static str {
                "override"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<Cap>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.insert_extension(Cap("override"));
                Ok(())
            }
        }
        impl Plugin for Consumer {
            fn name(&self) -> &'static str {
                "consumer"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<Cap>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                assert_eq!(app.require_extension::<Cap>()?.0, "override");
                Ok(())
            }
        }

        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(Consumer)
            .plugin(First)
            .plugin(Override)
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["first", "override", "consumer"]);
    }

    #[test]
    fn finish_phase_supports_reverse_registration_registry() {
        #[derive(Default)]
        struct CommandRegistry(Vec<&'static str>);

        struct HostPlugin(Trace);
        struct ChildPlugin;

        impl Plugin for HostPlugin {
            fn name(&self) -> &'static str {
                "host"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.provides::<CommandRegistry>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.extensions_mut()
                    .get_or_insert_with(CommandRegistry::default);
                self.0.push("build:host");
                Ok(())
            }
            fn finish(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                let reg = app.require_extension::<CommandRegistry>()?;
                assert_eq!(reg.0, vec!["/ping"]);
                self.0.push("finish:host");
                Ok(())
            }
        }

        impl Plugin for ChildPlugin {
            fn name(&self) -> &'static str {
                "child"
            }
            fn declare(&self, deps: &mut PluginDeps) {
                deps.requires_extension::<CommandRegistry>();
            }
            fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
                app.require_extension_mut::<CommandRegistry>()?
                    .0
                    .push("/ping");
                Ok(())
            }
        }

        let trace = Trace::default();
        let order = Bot::builder(test_app_info(), test_device_info())
            .plugin(ChildPlugin)
            .plugin(HostPlugin(trace.clone()))
            .validate_plugins()
            .unwrap();

        assert_eq!(order, vec!["host", "child"]);
        assert_eq!(trace.snapshot(), vec!["build:host", "finish:host"]);
    }
}
