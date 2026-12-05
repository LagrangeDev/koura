use std::{
    any::{Any, TypeId},
    fmt::{Debug, Formatter},
    future::Future,
    pin::Pin,
    sync::Arc,
};

use ahash::AHashMap;
use tokio_util::task::TaskTracker;
use tracing::error;

use super::Event;
use crate::common::Bot;

type BoxedFut = Pin<Box<dyn Future<Output = ()> + Send>>;
type HandlerFn<E> = Arc<dyn Fn(Arc<Bot>, E) -> BoxedFut + Send + Sync>;

trait ErasedHandlerList: Send + Sync {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn into_any(self: Box<Self>) -> Box<dyn Any>;
    fn append_from(&mut self, other: Box<dyn ErasedHandlerList>);
    fn len(&self) -> usize;
}

struct TypedHandlerList<E: Event> {
    handlers: Vec<HandlerFn<E>>,
}

impl<E: Event> Default for TypedHandlerList<E> {
    fn default() -> Self {
        Self {
            handlers: Vec::new(),
        }
    }
}

impl<E: Event> ErasedHandlerList for TypedHandlerList<E> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }

    fn append_from(&mut self, other: Box<dyn ErasedHandlerList>) {
        let other = other
            .into_any()
            .downcast::<TypedHandlerList<E>>()
            .expect("event bus TypeId collision");
        self.handlers.extend(other.handlers);
    }

    fn len(&self) -> usize {
        self.handlers.len()
    }
}

/// Type-indexed asynchronous event bus.
///
/// Built and merged during startup, then shared immutably at runtime without locks.
/// Dispatched handler tasks are tracked via `TaskTracker`.
#[derive(Default)]
pub struct EventBus {
    handlers: AHashMap<TypeId, Box<dyn ErasedHandlerList>>,
}

impl Debug for EventBus {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let total: usize = self.handlers.values().map(|list| list.len()).sum();
        f.debug_struct("EventBus")
            .field("event_types", &self.handlers.len())
            .field("handlers", &total)
            .finish()
    }
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<E, F, Fut, Err>(&mut self, f: F)
    where
        E: Event,
        F: Fn(Arc<Bot>, E) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Err>> + Send + 'static,
        Err: Debug,
    {
        let boxed: HandlerFn<E> = Arc::new(move |bot, ev| {
            let future = f(bot, ev);
            Box::pin(async move {
                if let Err(err) = future.await {
                    error!(event = E::NAME, ?err, "event handler failed");
                }
            })
        });
        let entry = self
            .handlers
            .entry(TypeId::of::<E>())
            .or_insert_with(|| Box::new(TypedHandlerList::<E>::default()));
        let list = entry
            .as_any_mut()
            .downcast_mut::<TypedHandlerList<E>>()
            .expect("event bus TypeId collision");
        list.handlers.push(boxed);
    }

    /// Merges all handlers from `other` into `self`, preserving registration order.
    pub fn merge(&mut self, other: EventBus) {
        for (type_id, list) in other.handlers {
            match self.handlers.get_mut(&type_id) {
                Some(existing) => existing.append_from(list),
                None => {
                    self.handlers.insert(type_id, list);
                }
            }
        }
    }

    pub fn handler_count<E: Event>(&self) -> usize {
        self.handlers
            .get(&TypeId::of::<E>())
            .map_or(0, |list| list.len())
    }

    pub fn emit<E: Event>(&self, bot: Arc<Bot>, tasks: &TaskTracker, event: E) {
        let Some(slot) = self.handlers.get(&TypeId::of::<E>()) else {
            return;
        };
        let Some(list) = slot.as_any().downcast_ref::<TypedHandlerList<E>>() else {
            return;
        };
        for handler in &list.handlers {
            let handler = handler.clone();
            let bot = bot.clone();
            let event = event.clone();
            tasks.spawn(async move {
                handler(bot, event).await;
            });
        }
    }
}
