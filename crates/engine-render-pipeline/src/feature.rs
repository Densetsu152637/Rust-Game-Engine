//! Render feature registration: stable names, named stages, before/after
//! constraints, deterministic order and per-view enable state.

use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Result, bail, ensure};
use crate::view::ViewId;
use std::collections::{BTreeMap, BTreeSet};

mod descriptor;

pub use descriptor::{FeatureDescriptor, FeatureNeeds, Stage, StageRule, validate_feature_name};

/// `(winner, loser)` pairs of features that cannot both run in one view: when
/// both are enabled the loser is reported as [`Activity::Superseded`] by the
/// winner and neither runs nor requests inputs. Names that are not registered
/// are ignored. Hardware ray-traced reflections replace screen-space ones; a
/// host that cannot run ray tracing must not enable its reflection feature (the
/// desktop host withdraws the request when it has no RT device).
const EXCLUSIVE_FEATURES: [(&str, &str); 1] = [(
    crate::pipeline::names::RT_REFLECTIONS,
    crate::pipeline::names::SSR,
)];

/// Longest feature name, in bytes.
pub const MAX_FEATURE_NAME_BYTES: usize = 64;
/// Most features one registry holds.
pub const MAX_FEATURES: usize = 256;
/// Most ordering constraints per feature.
pub const MAX_CONSTRAINTS: usize = 16;

/// A render feature: a pass (or group of passes) in one [`Stage`].
///
/// `prepare` runs once per device before the first frame (create pipelines
/// against [`FeatureSetup::view_layout`]); `encode` runs each frame for every
/// view that has the feature enabled, in stage order. Implementations own
/// their GPU objects. Errors stop the frame and name the feature.
pub trait PipelineFeature: Send + Sync + 'static {
    /// The feature's registration data: name, stage, ordering and needs.
    fn descriptor(&self) -> FeatureDescriptor;

    /// Create device objects, once per device before the first frame.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn prepare(&mut self, _setup: &FeatureSetup<'_>) -> BoxResult<()> {
        Ok(())
    }

    /// Invalidate CPU temporal state after an uncommitted attempt or camera cut.
    fn reset_history(&mut self, _view: ViewId) {}

    /// Finish one submitted scene evaluation. Called once per participating feature.
    fn finish_scene(&mut self, _view: ViewId, _evaluation_id: u64) {}

    /// Release all state associated with a closed view.
    fn forget_view(&mut self, _view: ViewId) {}

    /// Pin presentation-only data while a host composites a generated/real
    /// output sequence. End runs even when a begin/encode operation fails.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn begin_presentation_sequence(&mut self) -> BoxResult<()> {
        Ok(())
    }
    /// Release what [`Self::begin_presentation_sequence`] pinned.
    fn end_presentation_sequence(&mut self) {}

    /// Whether this Composite-stage feature needs a readable final image for
    /// this output. Inactive features encode nothing and allocate no scratch.
    fn composite_active(&self, _view: &crate::ViewData) -> bool {
        true
    }

    /// Opt into the shared painter stream. Items are merged at engine.sprites;
    /// use that node for constraints around the combined stream. The producer
    /// must retain a snapshot until every batch is encoded. None keeps the
    /// existing whole-feature Overlay behaviour; Some(empty) still finishes a
    /// producer once, so it can publish an empty report.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn overlay_items(
        &mut self,
        _view: &crate::ViewData,
    ) -> BoxResult<Option<Vec<crate::OverlayItem>>> {
        Ok(None)
    }

    /// Encode one batch of this producer's items from the shared painter stream.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default always fails, because a
    /// producer that returns items must implement this.
    fn encode_overlay(
        &mut self,
        _ctx: &mut FeatureContext<'_>,
        _batch: crate::OverlayBatch<'_>,
    ) -> BoxResult<()> {
        bail!("ordered overlay producer did not implement encode_overlay")
    }

    /// Encode this frame's work for the view in `ctx`.
    ///
    /// # Errors
    ///
    /// The implementation's own failure, which stops the frame.
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()>;
}

/// Where a registered feature's work comes from.
pub(crate) enum FeatureBody {
    /// Owned implementation run by the pipeline.
    Owned(Box<dyn PipelineFeature>),
    /// A node the host executes itself (built-in `engine.sprites` overlay).
    Host,
    /// Built-in work the pipeline performs inline (mesh passes, output).
    Builtin,
    /// A descriptor without an implementation (status previews only).
    Descriptor,
}

pub(crate) struct Registered {
    pub descriptor: FeatureDescriptor,
    pub body: FeatureBody,
    pub prepared: bool,
}

/// The registered features of a pipeline, in deterministic order.
///
/// Order: stages in [`Stage::ALL`] order; within a stage a topological sort
/// of the before/after constraints, ties broken by registration order. A
/// cycle or a constraint naming a feature of another stage is an error at
/// registration, leaving the registry unchanged.
///
/// # Examples
///
/// ```
/// use engine_render_pipeline::{
///     BoxResult, FeatureContext, FeatureDescriptor, FeatureRegistry, PipelineFeature, Stage,
/// };
///
/// struct Pass(FeatureDescriptor);
///
/// impl PipelineFeature for Pass {
///     fn descriptor(&self) -> FeatureDescriptor {
///         self.0.clone()
///     }
///
///     fn encode(&mut self, _ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
///         Ok(())
///     }
/// }
///
/// # fn main() -> engine_render_pipeline::Result<()> {
/// let mut registry = FeatureRegistry::default();
/// let vignette = FeatureDescriptor::new("game.vignette", Stage::PostProcess);
/// registry.register(Pass(vignette))?;
/// let bloom = FeatureDescriptor::new("game.bloom", Stage::PostProcess).before("game.vignette");
/// registry.register(Pass(bloom))?;
/// assert_eq!(registry.names(), ["game.bloom", "game.vignette"]);
/// # Ok(())
/// # }
/// ```
#[derive(Default)]
pub struct FeatureRegistry {
    pub(crate) features: Vec<Registered>,
    order: Vec<usize>,
}

impl FeatureRegistry {
    /// Register an owned feature.
    ///
    /// # Errors
    ///
    /// See [`Self::register_boxed`].
    pub fn register(&mut self, feature: impl PipelineFeature) -> Result<()> {
        self.register_boxed(Box::new(feature))
    }

    /// Register an engine-provided feature under the reserved `engine.`
    /// namespace (for example the desktop host's `engine.rt.*` lighting
    /// features). Game code uses [`Self::register`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if the name does not start
    /// with `engine.`, and for the name, limit, duplicate and ordering failures
    /// listed at [`Self::register_boxed`].
    pub fn register_engine(&mut self, feature: impl PipelineFeature) -> Result<()> {
        let descriptor = feature.descriptor();
        ensure!(
            descriptor.name.starts_with("engine."),
            "engine render features must be named `engine.*`: {}",
            descriptor.name
        );
        self.insert(descriptor, FeatureBody::Owned(Box::new(feature)))
    }

    /// [`Self::register`] for an already boxed feature.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid), leaving the registry
    /// unchanged, if the name is reserved (`engine.`) or malformed, is already
    /// registered, the registry holds [`MAX_FEATURES`] features, there are more than
    /// [`MAX_CONSTRAINTS`] constraints, a constraint name is malformed or names the
    /// feature itself or a feature of another stage, or the constraints form a cycle.
    pub fn register_boxed(&mut self, feature: Box<dyn PipelineFeature>) -> Result<()> {
        let descriptor = feature.descriptor();
        ensure!(
            !descriptor.name.starts_with("engine."),
            "render feature names starting with `engine.` are reserved: {}",
            descriptor.name
        );
        self.insert(descriptor, FeatureBody::Owned(feature))
    }

    pub(crate) fn insert(
        &mut self,
        descriptor: FeatureDescriptor,
        body: FeatureBody,
    ) -> Result<()> {
        validate_feature_name(&descriptor.name)?;
        ensure!(
            self.features.len() < MAX_FEATURES,
            "render feature limit of {MAX_FEATURES} exceeded"
        );
        ensure!(
            !self
                .features
                .iter()
                .any(|f| f.descriptor.name == descriptor.name),
            "duplicate render feature {}",
            descriptor.name
        );
        ensure!(
            descriptor.before.len() + descriptor.after.len() <= MAX_CONSTRAINTS,
            "render feature {} has more than {MAX_CONSTRAINTS} ordering constraints",
            descriptor.name
        );
        for name in descriptor.before.iter().chain(&descriptor.after) {
            validate_feature_name(name)?;
            ensure!(
                *name != descriptor.name,
                "render feature {} cannot be ordered relative to itself",
                descriptor.name
            );
        }
        let mut descriptors: Vec<&FeatureDescriptor> =
            self.features.iter().map(|f| &f.descriptor).collect();
        descriptors.push(&descriptor);
        let order = compute_order(&descriptors)?;
        self.features.push(Registered {
            descriptor,
            body,
            prepared: false,
        });
        self.order = order;
        Ok(())
    }

    /// Indices in execution order.
    pub(crate) fn ordered(&self) -> &[usize] {
        &self.order
    }

    /// Descriptors in execution order.
    pub fn descriptors(&self) -> impl Iterator<Item = &FeatureDescriptor> {
        self.order.iter().map(|&i| &self.features[i].descriptor)
    }

    /// Names in execution order.
    pub fn names(&self) -> Vec<&str> {
        self.descriptors().map(|d| d.name.as_str()).collect()
    }

    /// Number of registered features.
    pub fn len(&self) -> usize {
        self.features.len()
    }

    /// Whether no feature is registered.
    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }

    /// The descriptor of the feature called `name`.
    pub fn descriptor(&self, name: &str) -> Option<&FeatureDescriptor> {
        self.features
            .iter()
            .map(|f| &f.descriptor)
            .find(|d| d.name == name)
    }

    /// Move every owned feature of `other` into this registry (in `other`'s
    /// registration order). Fails without changes on the first conflict.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a duplicate name, more
    /// than [`MAX_FEATURES`] features, or constraints that cross stages or form a
    /// cycle once both sets are combined.
    pub fn absorb(&mut self, other: FeatureRegistry) -> Result<()> {
        let mut candidate: Vec<&FeatureDescriptor> =
            self.features.iter().map(|f| &f.descriptor).collect();
        for feature in &other.features {
            ensure!(
                !candidate.iter().any(|d| d.name == feature.descriptor.name),
                "duplicate render feature {}",
                feature.descriptor.name
            );
            candidate.push(&feature.descriptor);
        }
        ensure!(
            candidate.len() <= MAX_FEATURES,
            "render feature limit of {MAX_FEATURES} exceeded"
        );
        let order = compute_order(&candidate)?;
        self.features.extend(other.features);
        self.order = order;
        Ok(())
    }

    /// Running presentation extensions that cannot be replayed without scene
    /// targets/history. This remains a pure capability query on headless hosts.
    pub fn presentation_blockers(&self, overrides: &FeatureOverrides) -> Vec<String> {
        let resolved = self.resolve(overrides);
        self.descriptors()
            .filter(|d| {
                matches!(d.stage, Stage::Overlay | Stage::Composite)
                    && !d.replayable
                    && resolved.is_enabled(&d.name)
            })
            .map(|d| d.name.clone())
            .collect()
    }

    /// The same descriptors without implementations, for status previews
    /// (resolving per-view state without a device).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if a descriptor is rejected
    /// when registered again.
    pub fn descriptor_copy(&self) -> Result<FeatureRegistry> {
        let mut copy = FeatureRegistry::default();
        for &index in &self.order {
            copy.insert(
                self.features[index].descriptor.clone(),
                FeatureBody::Descriptor,
            )?;
        }
        Ok(copy)
    }

    /// Resolve which features are enabled for one view.
    pub fn resolve(&self, overrides: &FeatureOverrides) -> ResolvedFeatures {
        self.resolve_implied(overrides, &[])
    }

    /// [`Self::resolve`] with features the view's settings turn on: an
    /// `implied` name paired with `true` counts as a view override that enables
    /// it, unless `overrides` names it. Implied names must be registered; they
    /// are never reported as unknown.
    pub(crate) fn resolve_implied(
        &self,
        overrides: &FeatureOverrides,
        implied: &[(&str, bool)],
    ) -> ResolvedFeatures {
        let mut states = Vec::with_capacity(self.features.len());
        for &index in &self.order {
            let descriptor = &self.features[index].descriptor;
            let override_value = overrides.get(&descriptor.name).or_else(|| {
                implied
                    .iter()
                    .any(|&(name, on)| on && name == descriptor.name)
                    .then_some(true)
            });
            let (enabled, source) = match (descriptor.required, override_value) {
                (true, Some(false)) => (true, EnableSource::RequiredOverrideIgnored),
                (true, _) => (true, EnableSource::Required),
                (false, Some(value)) => (value, EnableSource::ViewOverride),
                (false, None) => (descriptor.enabled_by_default, EnableSource::Default),
            };
            states.push(FeatureState {
                index,
                name: descriptor.name.clone(),
                stage: descriptor.stage,
                enabled,
                source,
                activity: if enabled {
                    Activity::Pending
                } else {
                    Activity::Disabled
                },
            });
        }
        // Single-winner stages: only the last enabled feature runs.
        for stage in Stage::ALL
            .into_iter()
            .filter(|s| s.rule() == StageRule::LastEnabledWins)
        {
            let winner = states
                .iter()
                .rposition(|s| s.stage == stage && s.enabled)
                .map(|i| states[i].name.clone());
            for state in states.iter_mut().filter(|s| s.stage == stage && s.enabled) {
                if Some(&state.name) != winner.as_ref() {
                    state.activity = Activity::Superseded(winner.clone().unwrap_or_default());
                }
            }
        }
        for (winner, loser) in EXCLUSIVE_FEATURES {
            if states.iter().any(|s| s.name == winner && s.runs())
                && let Some(state) = states.iter_mut().find(|s| s.name == loser && s.runs())
            {
                state.activity = Activity::Superseded(winner.to_owned());
            }
        }
        let unknown = overrides
            .iter()
            .filter(|(name, _)| self.descriptor(name).is_none())
            .map(|(name, _)| name.to_owned())
            .collect();
        ResolvedFeatures { states, unknown }
    }

    pub(crate) fn needs(&self, resolved: &ResolvedFeatures) -> FeatureNeeds {
        resolved
            .states
            .iter()
            .filter(|s| s.runs())
            .fold(FeatureNeeds::default(), |needs, s| {
                needs.union(self.features[s.index].descriptor.needs)
            })
    }
}

/// Features registered by game code or other crates before the host creates
/// its renderer (a world resource the runner hands to the renderer).
#[derive(bevy_ecs::prelude::Resource, Default)]
pub struct PipelineFeatures(pub FeatureRegistry);

impl PipelineFeatures {
    /// Register an owned game feature.
    ///
    /// # Errors
    ///
    /// See [`FeatureRegistry::register_boxed`].
    pub fn register(&mut self, feature: impl PipelineFeature) -> Result<()> {
        self.0.register(feature)
    }
}

/// Per-view enable overrides by feature name (authored on `Camera3D` as
/// `render_features`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureOverrides(pub BTreeMap<String, bool>);

impl FeatureOverrides {
    /// The override for `name`, if the view sets one.
    pub fn get(&self, name: &str) -> Option<bool> {
        self.0.get(name).copied()
    }

    /// Enable or disable the feature called `name` in this view.
    pub fn set(&mut self, name: impl Into<String>, enabled: bool) {
        self.0.insert(name.into(), enabled);
    }

    /// The overrides as `(name, enabled)`, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        self.0.iter().map(|(k, v)| (k.as_str(), *v))
    }
}

/// Why a feature is enabled or disabled in a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnableSource {
    /// The descriptor's default applies.
    Default,
    /// The view set it.
    ViewOverride,
    /// The feature is required.
    Required,
    /// The view tried to disable a required feature; it stays enabled.
    RequiredOverrideIgnored,
}

impl EnableSource {
    /// Stable lowercase name used in status reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ViewOverride => "view_override",
            Self::Required => "required",
            Self::RequiredOverrideIgnored => "required_override_ignored",
        }
    }
}

/// What a feature did in the last frame of a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    /// Enabled; not executed yet this frame.
    Pending,
    /// Encoded work this frame.
    Ran,
    /// Enabled, but nothing to do this frame (for example a prepass nobody
    /// needed, or an upscaler with equal render and output sizes).
    Idle,
    /// Not enabled in this view.
    Disabled,
    /// Enabled, but the named feature ran instead: the winner of a
    /// single-winner stage, or the feature the named one excludes (hardware
    /// ray-traced reflections replace `engine.ssr`).
    Superseded(String),
    /// Enabled, but the host replaced the stage (for example DLSS upscaling).
    ReplacedByHost,
}

impl Activity {
    /// Stable lowercase name used in status reports.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ran => "ran",
            Self::Idle => "idle",
            Self::Disabled => "disabled",
            Self::Superseded(_) => "superseded",
            Self::ReplacedByHost => "replaced_by_host",
        }
    }
}

/// One feature's state in one view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureState {
    pub(crate) index: usize,
    /// The feature's name.
    pub name: String,
    /// The stage it runs in.
    pub stage: Stage,
    /// Whether the view enables it.
    pub enabled: bool,
    /// Why it is enabled or disabled.
    pub source: EnableSource,
    /// What it did in the last frame.
    pub activity: Activity,
}

impl FeatureState {
    /// Enabled and not superseded.
    pub fn runs(&self) -> bool {
        self.enabled && !matches!(self.activity, Activity::Superseded(_))
    }
}

/// The resolved feature list of one view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedFeatures {
    /// In execution order.
    pub states: Vec<FeatureState>,
    /// Override names that match no registered feature.
    pub unknown: Vec<String>,
}

impl ResolvedFeatures {
    /// The state of the feature called `name`.
    pub fn get(&self, name: &str) -> Option<&FeatureState> {
        self.states.iter().find(|s| s.name == name)
    }

    /// Whether the feature runs in this view: enabled and not superseded.
    pub fn is_enabled(&self, name: &str) -> bool {
        self.get(name).is_some_and(FeatureState::runs)
    }

    pub(crate) fn set_activity(&mut self, name: &str, activity: Activity) {
        if let Some(state) = self.states.iter_mut().find(|s| s.name == name) {
            state.activity = activity;
        }
    }
}

/// Deterministic execution order (indices into `descriptors`).
fn compute_order(descriptors: &[&FeatureDescriptor]) -> Result<Vec<usize>> {
    let index_of: BTreeMap<&str, usize> = descriptors
        .iter()
        .enumerate()
        .map(|(i, d)| (d.name.as_str(), i))
        .collect();
    // Edges a -> b: a runs before b.
    let mut edges: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); descriptors.len()];
    for (i, descriptor) in descriptors.iter().enumerate() {
        let mut link = |from: usize, to: usize, other: &str| -> Result<()> {
            let (a, b) = (descriptors[from], descriptors[to]);
            if a.stage != b.stage {
                bail!(
                    "render feature {} orders itself against {other} of stage {}, but it runs in \
                     stage {}; constraints apply within one stage",
                    descriptor.name,
                    descriptors[index_of[other]].stage.name(),
                    descriptor.stage.name()
                );
            }
            edges[from].insert(to);
            Ok(())
        };
        for name in &descriptor.before {
            if let Some(&j) = index_of.get(name.as_str()) {
                link(i, j, name)?;
            }
        }
        for name in &descriptor.after {
            if let Some(&j) = index_of.get(name.as_str()) {
                link(j, i, name)?;
            }
        }
    }
    let mut incoming = vec![0usize; descriptors.len()];
    for targets in &edges {
        for &t in targets {
            incoming[t] += 1;
        }
    }
    let mut order = Vec::with_capacity(descriptors.len());
    for stage in Stage::ALL {
        let members: Vec<usize> = (0..descriptors.len())
            .filter(|&i| descriptors[i].stage == stage)
            .collect();
        let mut ready: BTreeSet<usize> = members
            .iter()
            .copied()
            .filter(|&i| incoming[i] == 0)
            .collect();
        let mut placed = 0;
        // Lowest registration index first among the ready set.
        while let Some(next) = ready.pop_first() {
            order.push(next);
            placed += 1;
            for &t in &edges[next] {
                incoming[t] -= 1;
                if incoming[t] == 0 {
                    ready.insert(t);
                }
            }
        }
        if placed != members.len() {
            let cycle: Vec<&str> = members
                .iter()
                .filter(|&&i| incoming[i] > 0)
                .map(|&i| descriptors[i].name.as_str())
                .collect();
            bail!(
                "render feature ordering cycle in stage {}: {}",
                stage.name(),
                cycle.join(", ")
            );
        }
    }
    Ok(order)
}

#[cfg(test)]
mod tests;
