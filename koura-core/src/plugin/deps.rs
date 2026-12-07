use std::{
    any::{TypeId, type_name},
    cmp::Reverse,
    collections::BinaryHeap,
    fmt,
};

use ahash::{AHashMap, AHashSet};
use thiserror::Error;
use tracing::warn;

use crate::{Extensions, Plugin};

/// Identifies a Rust type by both its [`TypeId`] and human-readable [`type_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeKey {
    pub type_id: TypeId,
    pub type_name: &'static str,
}

impl TypeKey {
    pub fn of<T: 'static>() -> Self {
        Self {
            type_id: TypeId::of::<T>(),
            type_name: type_name::<T>(),
        }
    }
}

impl fmt::Display for TypeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.type_name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DepTarget {
    Plugin(TypeKey),
    Extension(TypeKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PluginDep {
    target: DepTarget,
    optional: bool,
}

/// Declarative dependency and capability specification populated in [`Plugin::declare`].
#[derive(Debug, Default)]
pub struct PluginDeps {
    provides: Vec<TypeKey>,
    deps: Vec<PluginDep>,
}

impl PluginDeps {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares that this plugin inserts an extension of type `T` during [`Plugin::build`].
    ///
    /// Other plugins can depend on `T` via [`PluginDeps::requires_extension`] or
    /// [`PluginDeps::after_extension`] without coupling to this concrete plugin type.
    pub fn provides<T: Send + Sync + 'static>(&mut self) -> &mut Self {
        let key = TypeKey::of::<T>();
        if !self.provides.iter().any(|existing| existing.type_id == key.type_id) {
            self.provides.push(key);
        }
        self
    }

    /// Declares a hard dependency on concrete plugin `P`.
    ///
    /// Fails startup if `P` is not registered, and guarantees `P` builds before this plugin.
    pub fn requires_plugin<P: Plugin>(&mut self) -> &mut Self {
        self.deps.push(PluginDep {
            target: DepTarget::Plugin(TypeKey::of::<P>()),
            optional: false,
        });
        self
    }

    /// Declares a soft ordering dependency on concrete plugin `P`.
    ///
    /// If `P` is registered, guarantees `P` builds before this plugin; otherwise ignored.
    pub fn after_plugin<P: Plugin>(&mut self) -> &mut Self {
        self.deps.push(PluginDep {
            target: DepTarget::Plugin(TypeKey::of::<P>()),
            optional: true,
        });
        self
    }

    /// Declares a hard dependency on extension capability `T`.
    ///
    /// Satisfied either by a registered plugin that declares [`PluginDeps::provides::<T>`]
    /// (which is guaranteed to build before this plugin) or by a value pre-inserted via
    /// [`crate::BotBuilder::extension`].
    pub fn requires_extension<T: Send + Sync + 'static>(&mut self) -> &mut Self {
        self.deps.push(PluginDep {
            target: DepTarget::Extension(TypeKey::of::<T>()),
            optional: false,
        });
        self
    }

    /// Declares a soft ordering dependency on extension capability `T`.
    ///
    /// If one or more registered plugins declare [`PluginDeps::provides::<T>`], they are
    /// guaranteed to build before this plugin; otherwise ignored.
    pub fn after_extension<T: Send + Sync + 'static>(&mut self) -> &mut Self {
        self.deps.push(PluginDep {
            target: DepTarget::Extension(TypeKey::of::<T>()),
            optional: true,
        });
        self
    }

    pub fn provided_extensions(&self) -> &[TypeKey] {
        &self.provides
    }
}

/// Errors raised while resolving or verifying plugin dependencies.
#[derive(Debug, Error)]
pub enum PluginDependencyError {
    #[error("plugin `{plugin}` requires plugin `{required_plugin}`, which is not registered")]
    MissingPlugin {
        plugin: &'static str,
        required_plugin: &'static str,
    },

    #[error(
        "plugin `{plugin}` requires extension `{required_extension}`, which is neither provided by any plugin nor pre-inserted in BotBuilder"
    )]
    MissingExtension {
        plugin: &'static str,
        required_extension: &'static str,
    },

    #[error("plugin `{plugin}` cannot depend on itself (`{target}`)")]
    SelfDependency {
        plugin: &'static str,
        target: &'static str,
    },

    #[error("cyclic plugin dependency detected: {}", .cycle.join(" -> "))]
    CyclicDependency { cycle: Vec<String> },

    #[error(
        "plugin `{plugin}` declared provides `{extension}`, but did not insert it into extensions during build"
    )]
    DeclaredExtensionNotInserted {
        plugin: &'static str,
        extension: &'static str,
    },
}

pub(crate) struct ResolvedPlugin {
    pub(crate) type_id: TypeId,
    pub(crate) plugin: Box<dyn Plugin>,
    pub(crate) provides: Vec<TypeKey>,
}

/// Resolves plugin dependencies and returns plugins in a deterministic topological build order.
///
/// Uses Kahn's algorithm with a min-heap keyed by original registration index so that an already
/// valid registration order is preserved with zero unnecessary reordering.
pub(crate) fn resolve_plugin_order(
    entries: Vec<(TypeId, Box<dyn Plugin>)>,
    preexisting_extensions: &Extensions,
) -> Result<Vec<ResolvedPlugin>, PluginDependencyError> {
    let n = entries.len();
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut specs = Vec::with_capacity(n);
    let mut plugin_by_type: AHashMap<TypeId, usize> = AHashMap::with_capacity(n);
    let mut ext_providers: AHashMap<TypeId, Vec<usize>> = AHashMap::new();

    for (idx, (type_id, plugin)) in entries.iter().enumerate() {
        let mut deps = PluginDeps::new();
        plugin.declare(&mut deps);

        plugin_by_type.insert(*type_id, idx);
        for key in &deps.provides {
            let providers = ext_providers.entry(key.type_id).or_default();
            if let Some(&first_idx) = providers.first() {
                warn!(
                    extension = key.type_name,
                    first_plugin = entries[first_idx].1.name(),
                    override_plugin = plugin.name(),
                    "multiple plugins declare provides for the same extension; later-registered plugin will override it"
                );
            }
            providers.push(idx);
        }

        specs.push(deps);
    }

    // `adj[provider]` lists consumers that must build after `provider`.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    // `depends_on[consumer]` lists providers that `consumer` depends on (used for cycle reporting).
    let mut depends_on: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];
    let mut seen_edges: AHashSet<(usize, usize)> = AHashSet::new();

    let mut add_edge = |provider: usize, consumer: usize| {
        if seen_edges.insert((provider, consumer)) {
            adj[provider].push(consumer);
            depends_on[consumer].push(provider);
            in_degree[consumer] += 1;
        }
    };

    for (consumer, spec) in specs.iter().enumerate() {
        let consumer_name = entries[consumer].1.name();
        for dep in &spec.deps {
            match dep.target {
                DepTarget::Plugin(key) => match plugin_by_type.get(&key.type_id).copied() {
                    Some(provider) => {
                        if provider == consumer {
                            return Err(PluginDependencyError::SelfDependency {
                                plugin: consumer_name,
                                target: key.type_name,
                            });
                        }
                        add_edge(provider, consumer);
                    }
                    None => {
                        if !dep.optional {
                            return Err(PluginDependencyError::MissingPlugin {
                                plugin: consumer_name,
                                required_plugin: key.type_name,
                            });
                        }
                    }
                },
                DepTarget::Extension(key) => {
                    let mut self_provides = false;
                    let mut found_other_provider = false;

                    if let Some(providers) = ext_providers.get(&key.type_id) {
                        for &provider in providers {
                            if provider == consumer {
                                self_provides = true;
                            } else {
                                found_other_provider = true;
                                add_edge(provider, consumer);
                            }
                        }
                    }

                    if !found_other_provider
                        && !preexisting_extensions.contains_type_id(key.type_id)
                        && !dep.optional
                    {
                        if self_provides {
                            return Err(PluginDependencyError::SelfDependency {
                                plugin: consumer_name,
                                target: key.type_name,
                            });
                        }
                        return Err(PluginDependencyError::MissingExtension {
                            plugin: consumer_name,
                            required_extension: key.type_name,
                        });
                    }
                }
            }
        }
    }

    // Kahn's algorithm with min-heap on original registration index for deterministic,
    // minimal-perturbation ordering.
    let mut ready: BinaryHeap<Reverse<usize>> = BinaryHeap::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(idx));
        }
    }

    let mut order = Vec::with_capacity(n);
    while let Some(Reverse(u)) = ready.pop() {
        order.push(u);
        for &v in &adj[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                ready.push(Reverse(v));
            }
        }
    }

    if order.len() < n {
        let cycle = find_cycle(&entries, &depends_on, &in_degree);
        return Err(PluginDependencyError::CyclicDependency { cycle });
    }

    let mut entry_slots: Vec<Option<(TypeId, Box<dyn Plugin>)>> =
        entries.into_iter().map(Some).collect();
    let mut provides_slots: Vec<Vec<TypeKey>> = specs.into_iter().map(|s| s.provides).collect();

    let mut resolved = Vec::with_capacity(n);
    for idx in order {
        let (type_id, plugin) = entry_slots[idx]
            .take()
            .expect("topological order contains duplicate index");
        let provides = std::mem::take(&mut provides_slots[idx]);
        resolved.push(ResolvedPlugin {
            type_id,
            plugin,
            provides,
        });
    }

    Ok(resolved)
}

/// Extracts a deterministic dependency cycle (`A -> B -> A`, meaning A depends on B, B depends on A)
/// among nodes left with non-zero in-degree after Kahn's algorithm.
fn find_cycle(
    entries: &[(TypeId, Box<dyn Plugin>)],
    depends_on: &[Vec<usize>],
    in_degree: &[usize],
) -> Vec<String> {
    let n = entries.len();
    // 0 = unvisited, 1 = visiting (on current DFS stack), 2 = visited
    let mut state = vec![0u8; n];
    let mut stack = Vec::new();

    fn dfs(
        u: usize,
        depends_on: &[Vec<usize>],
        in_degree: &[usize],
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<usize>> {
        state[u] = 1;
        stack.push(u);

        for &dep in &depends_on[u] {
            if in_degree[dep] == 0 {
                continue;
            }
            if state[dep] == 1 {
                let start = stack.iter().position(|&x| x == dep).unwrap_or(0);
                let mut cycle = stack[start..].to_vec();
                cycle.push(dep);
                return Some(cycle);
            }
            if state[dep] == 0
                && let Some(cycle) = dfs(dep, depends_on, in_degree, state, stack)
            {
                return Some(cycle);
            }
        }

        stack.pop();
        state[u] = 2;
        None
    }

    for i in 0..n {
        if in_degree[i] > 0
            && state[i] == 0
            && let Some(cycle_indices) = dfs(i, depends_on, in_degree, &mut state, &mut stack)
        {
            return cycle_indices
                .into_iter()
                .map(|idx| entries[idx].1.name().to_string())
                .collect();
        }
    }

    // Fallback (unreachable when Kahn's algorithm detects a cycle).
    (0..n)
        .filter(|&i| in_degree[i] > 0)
        .map(|i| entries[i].1.name().to_string())
        .collect()
}
