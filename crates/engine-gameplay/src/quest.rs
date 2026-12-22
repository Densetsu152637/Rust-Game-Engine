//! Quests: staged objectives fed by named events, flags and inventory contents.
//!
//! A [`QuestDef`] has prerequisites (quests that must be completed), ordered stages and
//! rewards. A stage's objectives all have to be done to advance; finishing the last stage
//! completes the quest and hands out its [`Rewards`] exactly once (the state change is the
//! only way to receive them). A quest is `Inactive`, `Active`, `Completed` or `Failed`.
//! Everything is pure and deterministic: progress is ordered by quest id and objective id.
pub use crate::error::QuestDefError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Most quests one document may define.
pub const MAX_QUESTS: usize = 256;
/// Most stages one quest may have.
pub const MAX_STAGES: usize = 16;
/// Most objectives one stage may have.
pub const MAX_OBJECTIVES: usize = 16;
/// Most quests whose progress one log keeps.
pub const MAX_TRACKED: usize = 256;

/// Payload constraints of an event: every `path` (dotted, `a.b`) must hold the value.
pub type Filter = BTreeMap<String, Value>;

/// What an objective waits for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObjectiveDef {
    /// Counts events named `event` whose payload matches `filter` up to `target`.
    Counter {
        /// Objective id, unique in the quest.
        id: String,
        /// Event name counted.
        event: String,
        /// Payload constraints the event must meet.
        #[serde(default)]
        filter: Filter,
        /// Count that completes the objective.
        target: u32,
    },
    /// Done when the flag is set (`QuestLog::set_flag`).
    Flag {
        /// Objective id, unique in the quest.
        id: String,
        /// Flag name.
        flag: String,
    },
    /// Done when the inventory holds `count` of `item` (checked when it changes).
    HasItem {
        /// Objective id, unique in the quest.
        id: String,
        /// Item id.
        item: String,
        /// Units needed.
        count: u32,
    },
}

impl ObjectiveDef {
    /// The objective id.
    pub fn id(&self) -> &str {
        match self {
            Self::Counter { id, .. } | Self::Flag { id, .. } | Self::HasItem { id, .. } => id,
        }
    }
}

/// One stage of a quest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StageDef {
    /// Stage id.
    pub id: String,
    /// Objectives that all have to be done.
    pub objectives: Vec<ObjectiveDef>,
}

/// An event name with payload constraints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventMatch {
    /// Event name.
    pub event: String,
    /// Payload constraints.
    #[serde(default)]
    pub filter: Filter,
}

/// Items given as a reward.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RewardItem {
    /// Item id.
    pub item: String,
    /// Units given.
    pub count: u32,
}

/// An event emitted as a reward.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RewardEvent {
    /// Event name.
    pub name: String,
    /// Event payload, an object or null.
    pub payload: Value,
}

impl Default for RewardEvent {
    fn default() -> Self {
        Self {
            name: String::new(),
            payload: Value::Null,
        }
    }
}

/// What completing a quest gives.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rewards {
    /// Items given to the owner.
    pub items: Vec<RewardItem>,
    /// Ability-system effect applied to the quest owner.
    pub effect: Option<String>,
    /// Engine event emitted at the quest owner.
    pub event: Option<RewardEvent>,
}

/// A quest definition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuestDef {
    /// Quest id, unique in the document.
    pub id: String,
    /// Quests that must be completed before this one can start.
    pub prerequisites: Vec<String>,
    /// Stages, completed in order.
    pub stages: Vec<StageDef>,
    /// What completing the quest gives.
    pub rewards: Rewards,
    /// Events that fail the quest while it is active.
    pub fail_on: Vec<EventMatch>,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn event_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

/// Checks the quests of a document against its items and effects.
///
/// # Errors
/// The first problem, naming the quest.
pub fn validate_quests(
    quests: &[QuestDef],
    items: &BTreeSet<&str>,
    effects: &BTreeSet<&str>,
) -> Result<(), QuestDefError> {
    if quests.len() > MAX_QUESTS {
        return Err(QuestDefError::TooMany);
    }
    let mut ids = BTreeSet::new();
    for quest in quests {
        if !name_ok(&quest.id) || !ids.insert(quest.id.as_str()) {
            return Err(QuestDefError::InvalidId {
                quest: quest.id.clone(),
            });
        }
    }
    for quest in quests {
        check_quest(quest, &ids, items, effects).map_err(|reason| QuestDefError::Invalid {
            quest: quest.id.clone(),
            reason,
        })?;
    }
    // Prerequisite cycles would make a quest unstartable.
    for quest in quests {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<&str> = quest.prerequisites.iter().map(String::as_str).collect();
        while let Some(next) = stack.pop() {
            if next == quest.id {
                return Err(QuestDefError::Cycle {
                    quest: quest.id.clone(),
                });
            }
            if seen.insert(next)
                && let Some(def) = quests.iter().find(|q| q.id == next)
            {
                stack.extend(def.prerequisites.iter().map(String::as_str));
            }
        }
    }
    Ok(())
}

/// One quest against the known quest ids, items and effects.
fn check_quest(
    quest: &QuestDef,
    ids: &BTreeSet<&str>,
    items: &BTreeSet<&str>,
    effects: &BTreeSet<&str>,
) -> Result<(), String> {
    let q = &quest.id;
    if quest.stages.is_empty() || quest.stages.len() > MAX_STAGES {
        return Err(format!("quest {q}: 1..={MAX_STAGES} stages"));
    }
    for p in &quest.prerequisites {
        if !ids.contains(p.as_str()) || p == q {
            return Err(format!("quest {q}: unknown or self prerequisite {p:?}"));
        }
    }
    let mut objective_ids = BTreeSet::new();
    for stage in &quest.stages {
        if !name_ok(&stage.id) {
            return Err(format!("quest {q}: invalid stage id {:?}", stage.id));
        }
        if stage.objectives.is_empty() || stage.objectives.len() > MAX_OBJECTIVES {
            return Err(format!(
                "quest {q}: stage {} needs 1..={MAX_OBJECTIVES} objectives",
                stage.id
            ));
        }
        for objective in &stage.objectives {
            let oid = objective.id();
            if !name_ok(oid) || !objective_ids.insert(oid) {
                return Err(format!(
                    "quest {q}: objective id {oid:?} is invalid or repeated"
                ));
            }
            match objective {
                ObjectiveDef::Counter { event, target, .. } => {
                    if !event_ok(event) || *target == 0 || *target > 1_000_000 {
                        return Err(format!(
                            "quest {q}: objective {oid} needs a valid event and target 1..=1000000"
                        ));
                    }
                }
                ObjectiveDef::Flag { flag, .. } => {
                    if !name_ok(flag) {
                        return Err(format!("quest {q}: objective {oid} has an invalid flag"));
                    }
                }
                ObjectiveDef::HasItem { item, count, .. } => {
                    if !items.contains(item.as_str()) || *count == 0 {
                        return Err(format!(
                            "quest {q}: objective {oid} needs a known item and count >= 1"
                        ));
                    }
                }
            }
        }
    }
    for reward in &quest.rewards.items {
        if !items.contains(reward.item.as_str()) || reward.count == 0 {
            return Err(format!(
                "quest {q}: reward item {:?} is unknown or count is 0",
                reward.item
            ));
        }
    }
    if let Some(effect) = &quest.rewards.effect
        && !effects.contains(effect.as_str())
    {
        return Err(format!("quest {q}: unknown reward effect {effect:?}"));
    }
    if let Some(event) = &quest.rewards.event
        && (!event_ok(&event.name) || !(event.payload.is_null() || event.payload.is_object()))
    {
        return Err(format!(
            "quest {q}: reward event needs a valid name and an object payload"
        ));
    }
    if quest.fail_on.len() > 8 || quest.fail_on.iter().any(|m| !event_ok(&m.event)) {
        return Err(format!("quest {q}: at most 8 valid fail_on events"));
    }
    Ok(())
}

/// Where a quest stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestState {
    /// Never started, or abandoned.
    Inactive,
    /// In progress.
    Active,
    /// Finished successfully.
    Completed,
    /// Failed; it can be started again.
    Failed,
}

impl QuestState {
    /// Stable snake_case name, as reported to games.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inactive => "inactive",
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

/// Why a quest could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum QuestError {
    /// No quest has that id.
    Unknown,
    /// Already active or completed.
    NotStartable(QuestState),
    /// This prerequisite is not completed.
    Prerequisite(String),
    /// The log tracks too many quests.
    Capacity,
}

impl QuestError {
    /// Stable code for events and diagnostics.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unknown => "quest.unknown",
            Self::NotStartable(_) => "quest.not_startable",
            Self::Prerequisite(_) => "quest.prerequisite",
            Self::Capacity => "quest.capacity",
        }
    }
}

impl std::fmt::Display for QuestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotStartable(state) => write!(f, "quest.not_startable: {}", state.as_str()),
            Self::Prerequisite(p) => write!(f, "quest.prerequisite: {p}"),
            other => f.write_str(other.code()),
        }
    }
}
impl std::error::Error for QuestError {}

/// Something that happened to a quest.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum QuestEvent {
    /// A quest became active.
    Started {
        /// Quest id.
        quest: String,
    },
    /// An objective advanced.
    ObjectiveProgressed {
        /// Quest id.
        quest: String,
        /// Objective id.
        objective: String,
        /// Progress so far.
        value: u32,
        /// Progress that completes the objective.
        target: u32,
    },
    /// A quest moved to its next stage.
    StageAdvanced {
        /// Quest id.
        quest: String,
        /// The new stage id.
        stage: String,
    },
    /// Completed: deliver the rewards now (this is the only time they are returned).
    Completed {
        /// Quest id.
        quest: String,
        /// What the owner receives.
        rewards: Rewards,
    },
    /// An active quest failed.
    Failed {
        /// Quest id.
        quest: String,
    },
}

/// What the quest log may ask the game.
pub trait QuestContext {
    /// Whether the owner's inventory holds `count` units of `item`.
    fn has_item(&self, item: &str, count: u32) -> bool;
}

/// Context without an inventory.
pub struct NoContext;
impl QuestContext for NoContext {
    fn has_item(&self, _: &str, _: u32) -> bool {
        false
    }
}

/// Quest definitions indexed by id.
#[derive(Clone, Debug, Default)]
pub struct QuestTable {
    quests: BTreeMap<String, QuestDef>,
}

impl QuestTable {
    /// Indexes `quests` by id without validating them (see [`validate_quests`]).
    #[must_use]
    pub fn new(quests: &[QuestDef]) -> Self {
        Self {
            quests: quests.iter().map(|q| (q.id.clone(), q.clone())).collect(),
        }
    }
    /// The quest `id`.
    pub fn get(&self, id: &str) -> Option<&QuestDef> {
        self.quests.get(id)
    }
    /// Number of quests.
    pub fn len(&self) -> usize {
        self.quests.len()
    }
    /// Whether there are no quests.
    pub fn is_empty(&self) -> bool {
        self.quests.is_empty()
    }
    /// Event names some objective or failure condition listens for.
    pub fn listened_events(&self) -> BTreeSet<&str> {
        let mut names = BTreeSet::new();
        for quest in self.quests.values() {
            for m in &quest.fail_on {
                names.insert(m.event.as_str());
            }
            for stage in &quest.stages {
                for o in &stage.objectives {
                    if let ObjectiveDef::Counter { event, .. } = o {
                        names.insert(event.as_str());
                    }
                }
            }
        }
        names
    }
}

#[derive(Clone, Debug)]
struct Progress {
    state: QuestState,
    stage: usize,
    counters: BTreeMap<String, u32>,
    done: BTreeSet<String>,
}

/// Progress of one owner's quests.
///
/// ```
/// use engine_gameplay::quest::{NoContext, QuestDef, QuestLog, QuestState, QuestTable};
///
/// let quests: Vec<QuestDef> = serde_json::from_str(
///     r#"[{"id":"wolves","stages":[{"id":"hunt","objectives":[
///         {"type":"counter","id":"kills","event":"enemy.killed","target":1}]}]}]"#,
/// )?;
/// let table = QuestTable::new(&quests);
/// let mut log = QuestLog::default();
/// log.start(&table, "wolves", &NoContext)?;
/// assert_eq!(log.state("wolves"), QuestState::Active);
/// log.on_event(&table, "enemy.killed", &serde_json::json!({}), &NoContext);
/// assert_eq!(log.state("wolves"), QuestState::Completed);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct QuestLog {
    progress: BTreeMap<String, Progress>,
    flags: BTreeSet<String>,
}

fn lookup<'a>(payload: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(payload, |v, key| v.get(key))
}

fn loosely_equal(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// Whether `payload` satisfies every constraint of `filter`.
pub fn filter_matches(filter: &Filter, payload: &Value) -> bool {
    filter
        .iter()
        .all(|(path, expected)| lookup(payload, path).is_some_and(|v| loosely_equal(v, expected)))
}

impl QuestLog {
    /// State of `quest`; `Inactive` when untracked.
    pub fn state(&self, quest: &str) -> QuestState {
        self.progress
            .get(quest)
            .map_or(QuestState::Inactive, |p| p.state)
    }
    /// Whether `flag` is set.
    pub fn flag(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
    /// Set flags, in order.
    pub fn flags(&self) -> impl Iterator<Item = &str> {
        self.flags.iter().map(String::as_str)
    }
    /// `(quest, state)` of every tracked quest, ordered by id.
    pub fn states(&self) -> Vec<(String, QuestState)> {
        self.progress
            .iter()
            .map(|(id, p)| (id.clone(), p.state))
            .collect()
    }
    /// Current stage id and per-objective `(id, value, target)` of an active quest.
    pub fn objectives(&self, table: &QuestTable, quest: &str) -> Vec<(String, u32, u32)> {
        let (Some(def), Some(p)) = (table.get(quest), self.progress.get(quest)) else {
            return Vec::new();
        };
        let Some(stage) = def.stages.get(p.stage) else {
            return Vec::new();
        };
        stage
            .objectives
            .iter()
            .map(|o| {
                let target = match o {
                    ObjectiveDef::Counter { target, .. } => *target,
                    _ => 1,
                };
                let value = if p.done.contains(o.id()) {
                    target
                } else {
                    p.counters.get(o.id()).copied().unwrap_or(0)
                };
                (o.id().to_owned(), value, target)
            })
            .collect()
    }
    /// Current stage id of a tracked quest.
    pub fn stage(&self, table: &QuestTable, quest: &str) -> Option<String> {
        let p = self.progress.get(quest)?;
        table.get(quest)?.stages.get(p.stage).map(|s| s.id.clone())
    }

    /// Starts a quest that is inactive or failed and whose prerequisites are completed.
    ///
    /// # Errors
    /// See [`QuestError`].
    pub fn start(
        &mut self,
        table: &QuestTable,
        quest: &str,
        ctx: &dyn QuestContext,
    ) -> Result<Vec<QuestEvent>, QuestError> {
        let def = table.get(quest).ok_or(QuestError::Unknown)?;
        let state = self.state(quest);
        if matches!(state, QuestState::Active | QuestState::Completed) {
            return Err(QuestError::NotStartable(state));
        }
        if let Some(missing) = def
            .prerequisites
            .iter()
            .find(|p| self.state(p) != QuestState::Completed)
        {
            return Err(QuestError::Prerequisite(missing.clone()));
        }
        if !self.progress.contains_key(quest) && self.progress.len() >= MAX_TRACKED {
            return Err(QuestError::Capacity);
        }
        self.progress.insert(
            quest.to_owned(),
            Progress {
                state: QuestState::Active,
                stage: 0,
                counters: BTreeMap::new(),
                done: BTreeSet::new(),
            },
        );
        let mut events = vec![QuestEvent::Started {
            quest: quest.to_owned(),
        }];
        self.settle(table, quest, ctx, &mut events);
        Ok(events)
    }

    /// Drops an active quest's progress; it becomes inactive again. Returns whether it was
    /// active.
    pub fn abandon(&mut self, quest: &str) -> bool {
        if self.state(quest) == QuestState::Active {
            self.progress.remove(quest);
            true
        } else {
            false
        }
    }

    /// Fails an active quest.
    pub fn fail(&mut self, quest: &str) -> Vec<QuestEvent> {
        match self.progress.get_mut(quest) {
            Some(p) if p.state == QuestState::Active => {
                p.state = QuestState::Failed;
                vec![QuestEvent::Failed {
                    quest: quest.to_owned(),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Feeds an event: fails quests whose `fail_on` matches, then advances counters.
    pub fn on_event(
        &mut self,
        table: &QuestTable,
        name: &str,
        payload: &Value,
        ctx: &dyn QuestContext,
    ) -> Vec<QuestEvent> {
        let mut events = Vec::new();
        let active: Vec<String> = self
            .progress
            .iter()
            .filter(|(_, p)| p.state == QuestState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for id in active {
            let Some(def) = table.get(&id) else {
                continue;
            };
            if def
                .fail_on
                .iter()
                .any(|m| m.event == name && filter_matches(&m.filter, payload))
            {
                events.extend(self.fail(&id));
                continue;
            }
            // `id` came from the tracked quests above.
            let Some(p) = self.progress.get_mut(&id) else {
                continue;
            };
            let Some(stage) = def.stages.get(p.stage) else {
                continue;
            };
            for objective in &stage.objectives {
                let ObjectiveDef::Counter {
                    id: oid,
                    event,
                    filter,
                    target,
                } = objective
                else {
                    continue;
                };
                if event != name || p.done.contains(oid) || !filter_matches(filter, payload) {
                    continue;
                }
                let value = p.counters.entry(oid.clone()).or_default();
                *value += 1;
                let now = *value;
                events.push(QuestEvent::ObjectiveProgressed {
                    quest: id.clone(),
                    objective: oid.clone(),
                    value: now.min(*target),
                    target: *target,
                });
                if now >= *target {
                    p.done.insert(oid.clone());
                }
            }
            self.settle(table, &id, ctx, &mut events);
        }
        events
    }

    /// Sets a flag and re-checks flag objectives.
    pub fn set_flag(
        &mut self,
        table: &QuestTable,
        flag: &str,
        ctx: &dyn QuestContext,
    ) -> Vec<QuestEvent> {
        if !self.flags.insert(flag.to_owned()) {
            return Vec::new();
        }
        self.refresh(table, ctx)
    }

    /// Re-checks flag and has-item objectives of every active quest (call after the
    /// inventory changed).
    pub fn refresh(&mut self, table: &QuestTable, ctx: &dyn QuestContext) -> Vec<QuestEvent> {
        let mut events = Vec::new();
        let active: Vec<String> = self
            .progress
            .iter()
            .filter(|(_, p)| p.state == QuestState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        for id in active {
            self.settle(table, &id, ctx, &mut events);
        }
        events
    }

    /// Marks flag/has-item objectives of the current stage, then advances stages and
    /// completes the quest while the stage is done.
    fn settle(
        &mut self,
        table: &QuestTable,
        id: &str,
        ctx: &dyn QuestContext,
        events: &mut Vec<QuestEvent>,
    ) {
        let Some(def) = table.get(id) else {
            return;
        };
        loop {
            let flags = &self.flags;
            let Some(p) = self.progress.get_mut(id) else {
                return;
            };
            if p.state != QuestState::Active {
                return;
            }
            let Some(stage) = def.stages.get(p.stage) else {
                return;
            };
            for objective in &stage.objectives {
                if p.done.contains(objective.id()) {
                    continue;
                }
                let reached = match objective {
                    ObjectiveDef::Flag { flag, .. } => flags.contains(flag),
                    ObjectiveDef::HasItem { item, count, .. } => ctx.has_item(item, *count),
                    ObjectiveDef::Counter { .. } => false,
                };
                if reached {
                    p.done.insert(objective.id().to_owned());
                    events.push(QuestEvent::ObjectiveProgressed {
                        quest: id.to_owned(),
                        objective: objective.id().to_owned(),
                        value: 1,
                        target: 1,
                    });
                }
            }
            if !stage.objectives.iter().all(|o| p.done.contains(o.id())) {
                return;
            }
            p.stage += 1;
            p.counters.clear();
            p.done.clear();
            if p.stage >= def.stages.len() {
                p.state = QuestState::Completed;
                events.push(QuestEvent::Completed {
                    quest: id.to_owned(),
                    rewards: def.rewards.clone(),
                });
                return;
            }
            events.push(QuestEvent::StageAdvanced {
                quest: id.to_owned(),
                stage: def.stages[p.stage].id.clone(),
            });
        }
    }
}
