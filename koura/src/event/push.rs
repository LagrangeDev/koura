use std::{
    borrow::Cow,
    fmt::{Debug, Formatter},
    sync::Arc,
};

use ahash::AHashMap;
use anyhow::Context as _;
use tokio_util::task::TaskTracker;
use tracing::{debug, trace};

use crate::{
    common::{Bot, Extensions},
    event::{Event, EventBus},
    service::{PacketEnv, packet::sso_packet::SsoPacket},
};

/// Context passed to a downlink `PushHandler` when a server push packet arrives.
pub struct PushContext<'a> {
    pub packet: &'a SsoPacket,
    pub env: &'a PacketEnv<'a>,
    pub bot: &'a Arc<Bot>,
    pub events: &'a EventBus,
    pub extensions: &'a Extensions,
    pub(crate) tasks: &'a TaskTracker,
}

impl<'a> PushContext<'a> {
    pub fn emit<E: Event>(&self, event: E) {
        self.events.emit(self.bot.clone(), self.tasks, event);
    }
}

/// Stateful handler for a server-initiated SSO push command.
pub trait PushHandler: Send + Sync + 'static {
    fn handle(&self, ctx: &PushContext<'_>) -> anyhow::Result<()>;
}

struct FnPushHandler<F>(F);

impl<F> PushHandler for FnPushHandler<F>
where
    F: Fn(&PushContext<'_>) -> anyhow::Result<()> + Send + Sync + 'static,
{
    fn handle(&self, ctx: &PushContext<'_>) -> anyhow::Result<()> {
        (self.0)(ctx)
    }
}

/// Explicit registry mapping downlink SSO command names to `PushHandler` instances.
#[derive(Default)]
pub struct PushRouter {
    handlers: AHashMap<Cow<'static, str>, Arc<dyn PushHandler>>,
}

impl Debug for PushRouter {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushRouter")
            .field("commands", &self.handlers.len())
            .finish()
    }
}

impl PushRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<H: PushHandler>(
        &mut self,
        command: impl Into<Cow<'static, str>>,
        handler: H,
    ) -> Option<Arc<dyn PushHandler>> {
        let command = command.into();
        let prev = self.handlers.insert(command.clone(), Arc::new(handler));
        if prev.is_some() {
            debug!(command = %command, "replaced existing push handler");
        }
        prev
    }

    pub fn register_fn<F>(
        &mut self,
        command: impl Into<Cow<'static, str>>,
        f: F,
    ) -> Option<Arc<dyn PushHandler>>
    where
        F: Fn(&PushContext<'_>) -> anyhow::Result<()> + Send + Sync + 'static,
    {
        self.register(command, FnPushHandler(f))
    }

    pub fn contains(&self, command: &str) -> bool {
        self.handlers.contains_key(command)
    }

    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }

    pub fn dispatch(&self, ctx: &PushContext<'_>) -> anyhow::Result<()> {
        match self.handlers.get(ctx.packet.command.as_str()) {
            None => {
                trace!(command = %ctx.packet.command, "no push handler registered");
                Ok(())
            }
            Some(handler) => handler
                .handle(ctx)
                .with_context(|| format!("push handler error, cmd: {}", ctx.packet.command)),
        }
    }
}
