//! Authored definitions: attribute sets, gameplay effects and abilities.
//!
//! One [`Definitions`] document (the `gameplay` asset in `engine-project`) holds every
//! definition of a game. [`Definitions::compile`] validates it and indexes it by name into a
//! [`Library`] that the runtime shares.
use super::tags::Requirements;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod validate;

/// The only supported [`Definitions::version`].
pub const DOCUMENT_VERSION: u32 = 1;
/// Most attribute sets one document may hold.
pub const MAX_ATTRIBUTE_SETS: usize = 64;
/// Most attributes one set may hold.
pub const MAX_ATTRIBUTES_PER_SET: usize = 64;
/// Most effects one document may hold.
pub const MAX_EFFECTS: usize = 1024;
/// Most abilities one document may hold.
pub const MAX_ABILITIES: usize = 512;
/// Most modifiers one effect may have.
pub const MAX_MODIFIERS: usize = 16;
/// Most tags in one authored tag list.
pub const MAX_TAGS: usize = 32;
/// Most data-only steps one ability may have.
pub const MAX_STEPS: usize = 32;
/// Largest stack limit an effect may declare.
pub const MAX_STACKS: u32 = 1024;
/// Longest attribute set, attribute, effect or ability name, in bytes.
pub const MAX_NAME_LEN: usize = 64;
/// Shortest period of a periodic effect, in seconds.
pub const MIN_PERIOD: f32 = 0.01;
/// Longest duration, period or wait, in seconds.
pub const MAX_SECONDS: f32 = 86_400.0;
/// Largest absolute authored number.
pub const MAX_ABS_VALUE: f32 = 1.0e9;

/// The whole gameplay definition document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Definitions {
    /// Document format version; must be [`DOCUMENT_VERSION`].
    pub version: u32,
    /// Attribute sets actors may be given.
    pub attribute_sets: Vec<AttributeSetDef>,
    /// Gameplay effects.
    pub effects: Vec<EffectDef>,
    /// Abilities actors may be granted.
    pub abilities: Vec<AbilityDef>,
    /// Inventory item definitions (see `crate::inventory`).
    pub items: Vec<crate::inventory::ItemDef>,
    /// Quest definitions (see `crate::quest`).
    pub quests: Vec<crate::quest::QuestDef>,
}

impl Default for Definitions {
    fn default() -> Self {
        Self {
            version: DOCUMENT_VERSION,
            attribute_sets: Vec::new(),
            effects: Vec::new(),
            abilities: Vec::new(),
            items: Vec::new(),
            quests: Vec::new(),
        }
    }
}

/// A named group of attributes an actor is given together.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AttributeSetDef {
    /// Set name, unique in the document.
    pub name: String,
    /// Attributes in evaluation order: a clamp bound may only name an earlier attribute of
    /// the same set.
    pub attributes: Vec<AttributeDef>,
}

/// One numeric attribute and its clamp bounds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AttributeDef {
    /// Unique across every set of the document.
    pub name: String,
    /// Initial base value.
    pub base: f32,
    /// Lower clamp bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<Bound>,
    /// Upper clamp bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<Bound>,
}

/// A clamp bound: a number or the current value of another attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Bound {
    /// A fixed number.
    Value(f32),
    /// The current value of the named attribute.
    Attribute(String),
}

/// How a modifier combines with the base value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModOp {
    /// Added to the base value.
    #[default]
    Add,
    /// Multiplies the value; multipliers are summed as `1 + (m - 1)`.
    Multiply,
    /// Divides the value; divisors are summed as `1 + (d - 1)`.
    Divide,
    /// Replaces the value; the latest applied wins.
    Override,
}

/// One attribute change an effect makes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModifierDef {
    /// Name of the modified attribute.
    pub attribute: String,
    /// How the magnitude combines with the value.
    #[serde(default)]
    pub op: ModOp,
    /// Size of the change.
    pub magnitude: Magnitude,
}

/// How a modifier's magnitude is computed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Magnitude {
    /// `value + per_level * (level - 1)`.
    Scalable(ScalableFloat),
    /// `coefficient * (attribute + pre_add) + post_add`.
    AttributeBased(AttributeMagnitude),
}

/// A number that grows linearly with the level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScalableFloat {
    /// Value at level 1.
    pub value: f32,
    /// Added for every level above 1.
    pub per_level: f32,
}

impl ScalableFloat {
    /// The value at `level` (levels below 1 count as 1).
    pub fn at(&self, level: u32) -> f32 {
        self.value + self.per_level * level.saturating_sub(1) as f32
    }
}

/// Whose attribute an attribute-based magnitude reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureFrom {
    /// The actor that applied the effect.
    #[default]
    Source,
    /// The actor the effect is on.
    Target,
}

/// When an attribute-based magnitude reads its attribute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capture {
    /// Source attributes when the spec is made, target attributes when it is applied.
    #[default]
    Snapshot,
    /// Re-read on every evaluation (each aggregation or periodic execution).
    Live,
}

/// A magnitude computed from an attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AttributeMagnitude {
    /// Name of the attribute read.
    pub attribute: String,
    /// Whose attribute is read.
    pub from: CaptureFrom,
    /// When it is read.
    pub capture: Capture,
    /// Multiplies the attribute plus `pre_add`.
    pub coefficient: f32,
    /// Added before multiplying.
    pub pre_add: f32,
    /// Added after multiplying.
    pub post_add: f32,
}

impl Default for AttributeMagnitude {
    fn default() -> Self {
        Self {
            attribute: String::new(),
            from: CaptureFrom::Source,
            capture: Capture::Snapshot,
            coefficient: 1.0,
            pre_add: 0.0,
            post_add: 0.0,
        }
    }
}

impl AttributeMagnitude {
    /// The magnitude for an attribute value of `attribute`.
    pub fn from_value(&self, attribute: f32) -> f32 {
        self.coefficient * (attribute + self.pre_add) + self.post_add
    }
}

/// How long an effect lasts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurationPolicy {
    /// Executes once on the base value.
    #[default]
    Instant,
    /// Active for `duration` seconds, modifying current values.
    Duration,
    /// Active until removed.
    Infinite,
}

/// What happens to the period schedule when an inhibited effect resumes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InhibitionPolicy {
    /// The schedule kept running; executions due while inhibited were skipped.
    #[default]
    NeverReset,
    /// The next execution is one full period after resuming.
    ResetPeriod,
    /// Execute on resuming, then one full period later.
    ExecuteAndResetPeriod,
}

/// How repeated applications of an effect combine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackKind {
    /// Every application is a separate active effect.
    #[default]
    None,
    /// One stack per source on the target.
    BySource,
    /// One stack per target, whoever applied it.
    ByTarget,
}

/// What a stack application does to the duration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DurationRefresh {
    /// A successful stack application restarts the duration.
    #[default]
    RefreshOnSuccess,
    /// The running duration is kept.
    NeverRefresh,
}

/// What a stack application does to the period schedule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodReset {
    /// A successful stack application restarts the period schedule.
    #[default]
    ResetOnSuccess,
    /// The running schedule is kept.
    NeverReset,
}

/// What happens to a stack when the duration ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackExpiration {
    /// The whole stack is removed when the duration ends.
    #[default]
    ClearEntireStack,
    /// One stack is removed and the duration restarts for the rest.
    RemoveSingleStack,
    /// The duration restarts and the stack stays (removal is up to the game).
    RefreshDuration,
}

/// Stacking rules of an effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Stacking {
    /// How applications are grouped.
    pub kind: StackKind,
    /// Most stacks (1..=1024).
    pub limit: u32,
    /// What a stack application does to the duration.
    pub duration_refresh: DurationRefresh,
    /// What a stack application does to the period schedule.
    pub period_reset: PeriodReset,
    /// What happens when the duration ends.
    pub expiration: StackExpiration,
    /// Reject applications to a full stack instead of refreshing it.
    pub deny_overflow: bool,
}

impl Default for Stacking {
    fn default() -> Self {
        Self {
            kind: StackKind::None,
            limit: 1,
            duration_refresh: DurationRefresh::RefreshOnSuccess,
            period_reset: PeriodReset::ResetOnSuccess,
            expiration: StackExpiration::ClearEntireStack,
            deny_overflow: false,
        }
    }
}

/// A gameplay effect.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EffectDef {
    /// Effect name, unique in the document.
    pub name: String,
    /// How long the effect lasts.
    pub policy: DurationPolicy,
    /// Seconds, for the `duration` policy.
    pub duration: f32,
    /// Seconds between executions; 0 is not periodic. A periodic effect executes its
    /// modifiers on the base value instead of modifying the current value.
    pub period: f32,
    /// Whether a periodic effect also executes when applied.
    pub execute_on_application: bool,
    /// What happens to the period schedule when an inhibited effect resumes.
    pub inhibition: InhibitionPolicy,
    /// Attribute changes the effect makes.
    pub modifiers: Vec<ModifierDef>,
    /// How repeated applications combine.
    pub stacking: Stacking,
    /// Granted to the target while active (not instant).
    pub granted_tags: Vec<String>,
    /// Describe the effect; matched by `remove_effects_with_tags`.
    pub asset_tags: Vec<String>,
    /// Target tags needed to apply.
    pub application: Requirements,
    /// Target tags needed while active; otherwise the effect is inhibited (no modifiers,
    /// granted tags or executions).
    pub ongoing: Requirements,
    /// Active effects on the target whose asset or granted tags match are removed.
    pub remove_effects_with_tags: Vec<String>,
}

impl EffectDef {
    /// Whether the effect executes on a period (not instant and `period > 0`).
    pub fn is_periodic(&self) -> bool {
        self.policy != DurationPolicy::Instant && self.period > 0.0
    }
}

/// How behaviour objects are shared between activations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Instancing {
    /// One behaviour per actor and ability, reused; at most one activation at a time.
    #[default]
    PerActor,
    /// A new behaviour per activation; activations may overlap.
    PerExecution,
}

/// When an ability's cost and cooldown are committed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitPolicy {
    /// Cost and cooldown are committed right after activation.
    #[default]
    OnActivate,
    /// A `commit` step or native call commits.
    Manual,
}

/// Which actor a step affects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepTarget {
    /// The actor running the ability.
    #[default]
    Owner,
    /// The activation's target.
    Target,
}

/// One data-only behaviour step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Commits cost and cooldown; failure cancels the ability.
    Commit,
    /// Applies a gameplay effect.
    ApplyEffect(ApplyEffectStep),
    /// Waits before the next step.
    Wait(WaitStep),
    /// Emits a gameplay event.
    EmitEvent(EmitEventStep),
}

/// Parameters of an `apply_effect` step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApplyEffectStep {
    /// Name of the effect applied.
    pub effect: String,
    /// Which actor receives it.
    pub to: StepTarget,
    /// Effect level; the ability level when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
}

/// Parameters of a `wait` step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaitStep {
    /// Time to wait, in seconds.
    pub seconds: f32,
}

/// Parameters of an `emit_event` step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmitEventStep {
    /// Event name.
    pub event: String,
    /// Event payload, passed through unchanged.
    pub payload: Value,
}

/// An ability actors can be granted and activate.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AbilityDef {
    /// Ability name, unique in the document.
    pub name: String,
    /// Describe the ability; matched by cancel/block lists.
    pub tags: Vec<String>,
    /// Instant effect applied to the owner on commit; activation needs every modified
    /// attribute to stay at or above 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
    /// Duration effect applied to the owner on commit; its granted tags block activation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<String>,
    /// Granted to the owner while the ability is active.
    pub activation_owned_tags: Vec<String>,
    /// Tag rule the owner must meet to activate.
    pub owner: Requirements,
    /// Tag rule the instigator must meet to activate.
    pub source: Requirements,
    /// Tag rule the target must meet to activate.
    pub target: Requirements,
    /// Active abilities of the owner with a matching tag are cancelled on activation.
    pub cancel_abilities_with_tags: Vec<String>,
    /// Abilities with a matching tag cannot activate while this one is active.
    pub block_abilities_with_tags: Vec<String>,
    /// How behaviour objects are shared between activations.
    pub instancing: Instancing,
    /// When cost and cooldown are committed.
    pub commit: CommitPolicy,
    /// Registered native behaviour; exclusive with `steps`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
    /// Parameters handed to the native behaviour.
    pub params: Value,
    /// Data-only behaviour, run in order; the ability ends after the last step.
    pub steps: Vec<Step>,
    /// Gameplay event names that activate the ability.
    pub triggers: Vec<String>,
}

impl AbilityDef {
    /// Whether any step affects the target.
    pub fn needs_target(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s, Step::ApplyEffect(a) if a.to == StepTarget::Target))
    }
}

/// Validated, name-indexed definitions shared by the runtime.
#[derive(Debug)]
pub struct Library {
    doc: Definitions,
    sets: BTreeMap<String, usize>,
    attributes: BTreeMap<String, (usize, usize)>,
    effects: BTreeMap<String, usize>,
    abilities: BTreeMap<String, usize>,
}

impl Library {
    /// The validated document.
    pub fn definitions(&self) -> &Definitions {
        &self.doc
    }
    /// The attribute set `name` and its index.
    pub fn set(&self, name: &str) -> Option<(usize, &AttributeSetDef)> {
        self.sets
            .get(name)
            .map(|&i| (i, &self.doc.attribute_sets[i]))
    }
    /// The attribute set at `index`.
    ///
    /// # Panics
    /// When `index` is not the index of a set.
    pub fn set_at(&self, index: usize) -> &AttributeSetDef {
        &self.doc.attribute_sets[index]
    }
    /// The definition of the attribute `name`.
    pub fn attribute(&self, name: &str) -> Option<&AttributeDef> {
        self.attributes
            .get(name)
            .map(|&(s, a)| &self.doc.attribute_sets[s].attributes[a])
    }
    /// Whether some set defines the attribute `name`.
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attributes.contains_key(name)
    }
    /// The effect `name` and its index.
    pub fn effect(&self, name: &str) -> Option<(usize, &EffectDef)> {
        self.effects.get(name).map(|&i| (i, &self.doc.effects[i]))
    }
    /// The effect at `index`.
    ///
    /// # Panics
    /// When `index` is not the index of an effect.
    pub fn effect_at(&self, index: usize) -> &EffectDef {
        &self.doc.effects[index]
    }
    /// The ability `name` and its index.
    pub fn ability(&self, name: &str) -> Option<(usize, &AbilityDef)> {
        self.abilities
            .get(name)
            .map(|&i| (i, &self.doc.abilities[i]))
    }
    /// The ability at `index`.
    ///
    /// # Panics
    /// When `index` is not the index of an ability.
    pub fn ability_at(&self, index: usize) -> &AbilityDef {
        &self.doc.abilities[index]
    }
}
