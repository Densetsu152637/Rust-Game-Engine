//! Binding bookkeeping: the one-way and two-way passes over each UI root.
use super::{
    UiStringResolver,
    context::UiDataContext,
    template::DataItemText,
    widget::{evaluate_binding, read_widget},
};
use crate::{
    Result,
    ui_tree::{
        MAX_UI_ROOT_TEXT, UiBindMode, UiBindProperty, UiBinding, UiData, UiItemTexts, UiRoot,
    },
};
use bevy_ecs::prelude::{Resource, World};
use engine_project_core::ui_tree::binding::apply_value;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Counters of binding work, for tests and profiling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiBindingStats {
    /// Root evaluations that re-read the data (the version had changed).
    pub frames_evaluated: u64,
    /// Root evaluations skipped because nothing changed.
    pub frames_skipped: u64,
    /// Bindings whose source was read.
    pub evaluated: u64,
    /// Bindings that changed their widget property.
    pub applied: u64,
    /// Two-way writes into the data context.
    pub writes: u64,
}

#[derive(Debug, Default)]
struct RootBindings {
    entity: u64,
    epoch: u64,
    bindings: Vec<UiBinding>,
    /// Last value applied per binding.
    last: Vec<Option<Value>>,
    /// Last widget value seen per two-way binding.
    seen: Vec<Option<Value>>,
    seen_version: Option<u64>,
}

/// Binding bookkeeping (resource): change detection, the string resolver and
/// statistics.
#[derive(Default, Resource)]
pub struct UiBindingState {
    roots: BTreeMap<String, RootBindings>,
    components: BTreeMap<u64, Map<String, Value>>,
    resolver: Option<Arc<dyn UiStringResolver>>,
    epoch: u64,
    stats: UiBindingStats,
}

impl std::fmt::Debug for UiBindingState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiBindingState")
            .field("roots", &self.roots.keys().collect::<Vec<_>>())
            .field("stats", &self.stats)
            .finish()
    }
}

impl UiBindingState {
    /// The binding counters.
    pub fn stats(&self) -> UiBindingStats {
        self.stats
    }

    /// Install the message-key resolver and re-render every message binding.
    pub fn set_resolver(&mut self, resolver: Arc<dyn UiStringResolver>) {
        self.resolver = Some(resolver);
        self.epoch += 1;
    }

    /// Remove the string resolver.
    pub fn clear_resolver(&mut self) {
        self.resolver = None;
        self.epoch += 1;
    }

    /// Re-render every binding on the next tick (call after the locale changes).
    pub fn invalidate_strings(&mut self) {
        self.epoch += 1;
    }

    /// Forget caches (scene change); the next tick re-applies every binding.
    pub fn reset(&mut self) {
        self.roots.clear();
        self.components.clear();
    }

    pub(in crate::ui_tree) fn retain_roots(&mut self, ids: &BTreeSet<String>) {
        self.roots.retain(|id, _| ids.contains(id));
    }

    /// Merge changed `engine.UiData` components into `data`.
    pub(in crate::ui_tree) fn sync_components(
        &mut self,
        world: &World,
        data: &mut UiDataContext,
    ) -> Result<()> {
        let mut sources: Vec<(u64, &UiData)> = crate::walk::with::<UiData>(world)
            .filter_map(|e| e.get::<UiData>().map(|d| (e.id().to_bits(), d)))
            .collect();
        sources.sort_by_key(|(key, _)| *key);
        let live: BTreeSet<u64> = sources.iter().map(|(key, _)| *key).collect();
        for (key, component) in sources {
            if self.components.get(&key) != Some(&component.values) {
                data.merge(&component.values)?;
                self.components.insert(key, component.values.clone());
            }
        }
        self.components.retain(|key, _| live.contains(key));
        Ok(())
    }

    /// One-way pass: write changed source values into `root`'s widgets.
    pub(in crate::ui_tree) fn apply(
        &mut self,
        id: &str,
        entity: u64,
        root: &mut UiRoot,
        data: &UiDataContext,
    ) {
        let Self {
            roots,
            resolver,
            epoch,
            stats,
            ..
        } = self;
        if root.bindings.is_empty() {
            roots.remove(id);
            return;
        }
        let state = roots.entry(id.to_owned()).or_default();
        if state.entity != entity || state.epoch != *epoch || state.bindings != root.bindings {
            let n = root.bindings.len();
            *state = RootBindings {
                entity,
                epoch: *epoch,
                bindings: root.bindings.clone(),
                last: vec![None; n],
                seen: vec![None; n],
                seen_version: None,
            };
        }
        if state.seen_version == Some(data.version) {
            stats.frames_skipped += 1;
            return;
        }
        stats.frames_evaluated += 1;
        let index: BTreeMap<&str, usize> = root
            .tree
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.as_str(), i))
            .collect();
        let targets: Vec<Option<usize>> = root
            .bindings
            .iter()
            .map(|b| index.get(b.node.as_str()).copied())
            .collect();
        let resolver = resolver.as_deref();
        let mut spare = MAX_UI_ROOT_TEXT.saturating_sub(root.tree.text_bytes());
        for (i, binding) in root.bindings.iter().enumerate() {
            let Some(node) = targets[i] else {
                continue;
            };
            if binding.property == UiBindProperty::ItemText {
                continue;
            }
            stats.evaluated += 1;
            let source = evaluate_binding(binding, &data.root, resolver);
            let node = &mut root.tree.nodes[node];
            match source {
                Some(value) if state.last[i].as_ref() != Some(&value) => {
                    let before = node.widget.text_bytes();
                    apply_value(node, binding.property, &value, spare);
                    spare = (spare + before).saturating_sub(node.widget.text_bytes());
                    state.last[i] = Some(value);
                    stats.applied += 1;
                    if binding.mode == UiBindMode::TwoWay {
                        state.seen[i] = read_widget(node, binding.property);
                    }
                }
                None if binding.mode == UiBindMode::TwoWay && state.seen[i].is_none() => {
                    state.seen[i] = read_widget(node, binding.property);
                }
                _ => {}
            }
        }
        state.seen_version = Some(data.version);
    }

    /// Two-way pass: write widget changes made since the last pass into `data`.
    pub(in crate::ui_tree) fn write_back(
        &mut self,
        id: &str,
        root: &UiRoot,
        data: &mut UiDataContext,
    ) -> Result<()> {
        let Self { roots, stats, .. } = self;
        let Some(state) = roots.get_mut(id) else {
            return Ok(());
        };
        if state.bindings != root.bindings {
            return Ok(());
        }
        let before = data.version;
        let mut wrote = false;
        for (i, binding) in root.bindings.iter().enumerate() {
            if binding.mode != UiBindMode::TwoWay {
                continue;
            }
            let Some(node) = root.tree.find(&binding.node) else {
                continue;
            };
            let Some(current) = read_widget(&root.tree.nodes[node], binding.property) else {
                continue;
            };
            match &state.seen[i] {
                None => state.seen[i] = Some(current),
                Some(previous) if *previous != current => {
                    data.set(&binding.path, current.clone())?;
                    stats.writes += 1;
                    state.seen[i] = Some(current.clone());
                    state.last[i] = Some(current);
                    wrote = true;
                }
                Some(_) => {}
            }
        }
        // Our own writes must not be re-applied next tick, but changes made
        // by anyone else in between must still be.
        if wrote && state.seen_version == Some(before) && data.version >= before {
            state.seen_version = Some(data.version);
        }
        Ok(())
    }

    /// Per-item text source for `root`, if it has `itemText` bindings.
    pub fn item_texts(&self, root: &UiRoot, data: &UiDataContext) -> UiItemTexts {
        let by_node: BTreeMap<String, UiBinding> = root
            .bindings
            .iter()
            .filter(|b| b.property == UiBindProperty::ItemText)
            .map(|b| (b.node.clone(), b.clone()))
            .collect();
        if by_node.is_empty() {
            return UiItemTexts::default();
        }
        UiItemTexts::new(Arc::new(DataItemText {
            data: data.snapshot(),
            by_node,
            resolver: self.resolver.clone(),
        }))
    }
}
