use std::{
    any::{Any, TypeId},
    fmt::{Debug, Formatter},
};

use ahash::AHashMap;

/// Type-erased extension map populated during builder setup and frozen read-only at runtime.
#[derive(Default)]
pub struct Extensions {
    map: AHashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Debug for Extensions {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Extensions")
            .field("len", &self.map.len())
            .finish()
    }
}

impl Extensions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.map
            .insert(TypeId::of::<T>(), Box::new(value))
            .and_then(|boxed| boxed.downcast::<T>().ok())
            .map(|boxed| *boxed)
    }

    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.map
            .get(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast_ref::<T>())
    }

    pub fn get_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.map
            .get_mut(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast_mut::<T>())
    }

    pub fn require<T: Send + Sync + 'static>(&self) -> anyhow::Result<&T> {
        self.get::<T>().ok_or_else(|| {
            anyhow::anyhow!(
                "extension `{}` is not registered",
                std::any::type_name::<T>()
            )
        })
    }

    pub fn require_mut<T: Send + Sync + 'static>(&mut self) -> anyhow::Result<&mut T> {
        self.get_mut::<T>().ok_or_else(|| {
            anyhow::anyhow!(
                "extension `{}` is not registered",
                std::any::type_name::<T>()
            )
        })
    }

    pub fn get_or_insert_with<T: Send + Sync + 'static>(
        &mut self,
        f: impl FnOnce() -> T,
    ) -> &mut T {
        self.map
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(f()))
            .downcast_mut::<T>()
            .expect("extensions TypeId collision")
    }

    pub fn contains<T: Send + Sync + 'static>(&self) -> bool {
        self.contains_type_id(TypeId::of::<T>())
    }

    pub fn contains_type_id(&self, id: TypeId) -> bool {
        self.map.contains_key(&id)
    }

    pub fn remove<T: Send + Sync + 'static>(&mut self) -> Option<T> {
        self.map
            .remove(&TypeId::of::<T>())
            .and_then(|boxed| boxed.downcast::<T>().ok())
            .map(|boxed| *boxed)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn extend(&mut self, other: Extensions) {
        self.map.extend(other.map);
    }
}
