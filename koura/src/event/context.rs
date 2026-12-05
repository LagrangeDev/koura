use std::{
    fmt::{Debug, Formatter},
    sync::{Arc, OnceLock, Weak},
};

use tokio_util::task::TaskTracker;
use tracing::trace;

use crate::{
    common::{Bot, Extensions},
    event::{Event, EventBus, PushContext, PushRouter},
    service::{PacketEnv, packet::sso_packet::SsoPacket},
};

pub struct EventContext {
    router: PushRouter,
    bus: EventBus,
    extensions: Arc<Extensions>,
    tasks: TaskTracker,
    bot: OnceLock<Weak<Bot>>,
}

impl Debug for EventContext {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventContext")
            .field("bound", &self.bot.get().is_some())
            .field("router", &self.router)
            .field("bus", &self.bus)
            .finish()
    }
}

impl EventContext {
    pub(crate) fn new(
        router: PushRouter,
        bus: EventBus,
        extensions: Arc<Extensions>,
        tasks: TaskTracker,
    ) -> Self {
        Self {
            router,
            bus,
            extensions,
            tasks,
            bot: OnceLock::new(),
        }
    }

    pub(crate) fn bind_bot(&self, bot: Weak<Bot>) {
        let _ = self.bot.set(bot);
    }

    pub(crate) fn emit<E: Event>(&self, event: E) {
        let Some(bot) = self.bot.get().and_then(Weak::upgrade) else {
            trace!(event = E::NAME, "bot not bound, drop event");
            return;
        };
        self.bus.emit(bot, &self.tasks, event);
    }

    pub(crate) fn decode(&self, packet: SsoPacket, env: &PacketEnv<'_>) -> anyhow::Result<()> {
        let Some(bot) = self.bot.get().and_then(Weak::upgrade) else {
            trace!(command = %packet.command, "bot not bound, drop push packet");
            return Ok(());
        };
        let ctx = PushContext {
            packet: &packet,
            env,
            bot: &bot,
            events: &self.bus,
            extensions: &self.extensions,
            tasks: &self.tasks,
        };
        self.router.dispatch(&ctx)
    }
}
