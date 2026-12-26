//! The deterministic cell state machine and its priority/budget scheduler.
//!
//! Cells move `Unloaded -> Loading -> Loaded -> Unloading -> Unloaded`. [`Streamer::plan`]
//! decides, once per tick, which cells start loading and which start unloading; the host does
//! the actual work and reports back with `complete_load`, `fail_load` and `complete_unload`.
//!
//! Rules (all deterministic; ties break on [`CellId`] order):
//! * A cell is *wanted* when its layer is enabled and it is within the **load radius** of any
//!   source (or pinned). A loaded cell is *retained* while its layer is enabled and it is within
//!   the **unload radius** of any source (or pinned). Because `unload >= load` the band between
//!   the two radii is hysteresis: nothing there loads or unloads.
//! * A cell's *rank* is the best `(priority descending, distance ascending)` over the sources
//!   whose unload radius reaches it. Wanted cells start loading in rank order.
//! * Starting loads is limited per tick by a [`TickBudget`] (cells and bytes) and by
//!   `max_in_flight` (cells in `Loading`).
//! * `max_loaded` bounds cells that are `Loading`, `Loaded` or `Unloading`. When full, the
//!   worst-ranked unpinned `Loaded` cell is evicted for a strictly better candidate, so the
//!   farthest (lowest priority first) cells go first. Cells starting to unload in this plan
//!   count as freed: the host must finish them in the same tick.
use crate::budget::TickBudget;
use crate::grid::{CellKey, Grid};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

mod indexed;

/// A load fails this many times before it stops being retried automatically.
pub const MAX_AUTO_RETRIES: u32 = 3;
const MAX_BACKOFF_TICKS: u64 = 32;

/// Interned data layer handle. [`Layer::DEFAULT`] is the unnamed layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[must_use]
pub struct Layer(pub u16);
impl Layer {
    /// The unnamed layer, always present.
    pub const DEFAULT: Layer = Layer(0);
}

/// One cell: a position in the grid plus the data layer holding its content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellId {
    /// Grid position.
    pub key: CellKey,
    /// Data layer.
    pub layer: Layer,
}

/// Where a cell is in the `Unloaded -> Loading -> Loaded -> Unloading` cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellState {
    /// Not loaded.
    Unloaded,
    /// The host is loading the content.
    Loading,
    /// The content is present.
    Loaded,
    /// The host is removing the content.
    Unloading,
}

/// A point that pulls cells in: a camera or any other streaming source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    /// Absolute position in metres.
    pub position: [f64; 3],
    /// Higher priority sources are served first.
    pub priority: i32,
    /// Cells within this distance in metres are wanted.
    pub load_radius: f64,
    /// Raised to `load_radius` when smaller.
    pub unload_radius: f64,
}

/// Scheduler limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most cells that may start loading (or be applied) per tick, at least 1.
    pub cells_per_tick: usize,
    /// Byte budget per tick; `u64::MAX` is unlimited.
    pub bytes_per_tick: u64,
    /// Most cells in `Loading` at once, at least 1.
    pub max_in_flight: usize,
    /// Memory budget in cells (`Loading + Loaded + Unloading`), at least 1.
    pub max_loaded: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            cells_per_tick: 4,
            bytes_per_tick: u64::MAX,
            max_in_flight: 4,
            max_loaded: 64,
        }
    }
}

/// Position of a cell in the loading order; smaller is more important.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rank {
    neg_priority: i64,
    outside_view: bool,
    distance: f64,
}
impl Rank {
    const NONE: Rank = Rank {
        neg_priority: i64::MAX,
        outside_view: false,
        distance: f64::INFINITY,
    };
    const PINNED: Rank = Rank {
        neg_priority: i64::MIN,
        outside_view: false,
        distance: 0.0,
    };
    // View changes prioritize work without evicting loaded content on camera turns.
    fn residency(self) -> Self {
        Self {
            outside_view: false,
            ..self
        }
    }

    /// Distance to the deciding source in metres (infinite when no source reaches the cell).
    pub fn distance(&self) -> f64 {
        self.distance
    }
    /// Priority of the deciding source (`i64::MAX` for pinned cells).
    pub fn priority(&self) -> i64 {
        self.neg_priority.saturating_neg()
    }
}
impl Eq for Rank {}
impl PartialOrd for Rank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Rank {
    fn cmp(&self, other: &Self) -> Ordering {
        self.neg_priority
            .cmp(&other.neg_priority)
            .then(self.outside_view.cmp(&other.outside_view))
            .then(self.distance.total_cmp(&other.distance))
    }
}

/// What one [`Streamer::plan`] decided. The state changes are already applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// `Unloaded -> Loading`, in the order they should be served.
    pub start_loads: Vec<CellId>,
    /// `Loading -> Unloaded`: the cell is no longer wanted; discard the result of its load.
    pub cancel_loads: Vec<CellId>,
    /// `Loaded -> Unloading`: despawn the content and call `complete_unload`.
    pub start_unloads: Vec<CellId>,
    /// Bytes admitted by `start_loads`.
    pub bytes: u64,
}

/// Number of cells per state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Cells that are [`CellState::Unloaded`].
    pub unloaded: usize,
    /// Cells that are [`CellState::Loading`].
    pub loading: usize,
    /// Cells that are [`CellState::Loaded`].
    pub loaded: usize,
    /// Cells that are [`CellState::Unloading`].
    pub unloading: usize,
    /// Pinned cells, in any state.
    pub pinned: usize,
}

/// A misuse of the state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamError(pub String);
impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for StreamError {}

#[derive(Clone, Debug)]
struct Entry {
    bytes: u64,
    state: CellState,
    failures: u32,
    retry_at: u64,
    pinned: bool,
    rank: Rank,
    ranked_at: u64,
}

#[derive(Clone, Debug)]
struct LayerEntry {
    name: String,
    enabled: bool,
}

/// The scheduler. Holds every known cell and its state.
#[derive(Clone, Debug)]
pub struct Streamer {
    grid: Grid,
    limits: Limits,
    layers: Vec<LayerEntry>,
    cells: BTreeMap<CellId, Entry>,
    active: BTreeSet<CellId>,
    pinned: BTreeSet<CellId>,
    tick: u64,
}

impl Streamer {
    /// A scheduler with no cells and only the default layer. Zero limits are raised to 1.
    pub fn new(grid: Grid, limits: Limits) -> Self {
        Self {
            grid,
            limits: sanitize(limits),
            layers: vec![LayerEntry {
                name: String::new(),
                enabled: true,
            }],
            cells: BTreeMap::new(),
            active: BTreeSet::new(),
            pinned: BTreeSet::new(),
            tick: 0,
        }
    }
    /// The cell grid.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }
    /// The limits in effect.
    pub fn limits(&self) -> Limits {
        self.limits
    }
    /// Replaces the limits; zero limits are raised to 1.
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = sanitize(limits);
    }
    /// Number of plans made so far.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    // ---- layers -----------------------------------------------------------------------
    /// The handle of the layer `name`, creating it (enabled) when new. `""` is the default layer.
    ///
    ///
    /// # Errors
    /// [`StreamError`] when a new layer would exceed the `u16` handle range.
    pub fn layer(&mut self, name: &str) -> Result<Layer, StreamError> {
        if let Some(found) = self.layer_by_name(name) {
            return Ok(found);
        }
        let index = u16::try_from(self.layers.len())
            .map_err(|_| StreamError("too many data layers".into()))?;
        self.layers.push(LayerEntry {
            name: name.to_owned(),
            enabled: true,
        });
        Ok(Layer(index))
    }
    /// The handle of an existing layer.
    pub fn layer_by_name(&self, name: &str) -> Option<Layer> {
        self.layers
            .iter()
            .position(|l| l.name == name)
            .map(|i| Layer(i as u16))
    }
    /// The name of `layer`; empty for the default or an unknown layer.
    pub fn layer_name(&self, layer: Layer) -> &str {
        self.layers
            .get(usize::from(layer.0))
            .map_or("", |l| l.name.as_str())
    }
    /// Whether `layer` exists and is enabled.
    pub fn layer_enabled(&self, layer: Layer) -> bool {
        self.layers
            .get(usize::from(layer.0))
            .is_some_and(|l| l.enabled)
    }
    /// Enables or disables a layer. Cells of a disabled layer stop being retained and unload on
    /// the next plan.
    pub fn set_layer_enabled(&mut self, layer: Layer, enabled: bool) {
        if let Some(entry) = self.layers.get_mut(usize::from(layer.0)) {
            entry.enabled = enabled;
        }
    }
    /// Names and states of all layers in handle order.
    pub fn layers(&self) -> impl Iterator<Item = (Layer, &str, bool)> {
        self.layers
            .iter()
            .enumerate()
            .map(|(i, l)| (Layer(i as u16), l.name.as_str(), l.enabled))
    }

    // ---- cells ------------------------------------------------------------------------
    /// Registers a cell with its content size in bytes. Fails on duplicates.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown layer or a cell that is already registered.
    pub fn add_cell(&mut self, id: CellId, bytes: u64) -> Result<(), StreamError> {
        if usize::from(id.layer.0) >= self.layers.len() {
            return Err(StreamError(format!("unknown layer {}", id.layer.0)));
        }
        if self.cells.contains_key(&id) {
            return Err(StreamError(format!("duplicate cell {}", id.key)));
        }
        self.cells.insert(
            id,
            Entry {
                bytes,
                state: CellState::Unloaded,
                failures: 0,
                retry_at: 0,
                pinned: false,
                rank: Rank::NONE,
                ranked_at: 0,
            },
        );
        Ok(())
    }
    /// The state of a registered cell.
    pub fn state(&self, id: CellId) -> Option<CellState> {
        self.cells.get(&id).map(|e| e.state)
    }
    /// The registered content size of a cell.
    pub fn bytes(&self, id: CellId) -> Option<u64> {
        self.cells.get(&id).map(|e| e.bytes)
    }
    /// Failed loads since the last success or reset; 0 for an unknown cell.
    pub fn failures(&self, id: CellId) -> u32 {
        self.cells.get(&id).map_or(0, |e| e.failures)
    }
    /// Whether the cell is pinned.
    pub fn is_pinned(&self, id: CellId) -> bool {
        self.cells.get(&id).is_some_and(|e| e.pinned)
    }
    /// Rank computed by the last plan, including any visibility preference for load work.
    pub fn rank(&self, id: CellId) -> Option<Rank> {
        self.cells.get(&id).map(|e| {
            if e.ranked_at == self.tick {
                e.rank
            } else {
                Rank::NONE
            }
        })
    }
    /// Every registered cell and its state, in [`CellId`] order.
    pub fn cells(&self) -> impl Iterator<Item = (CellId, CellState)> + '_ {
        self.cells.iter().map(|(id, e)| (*id, e.state))
    }
    /// Number of registered cells.
    pub fn cell_count(&self) -> usize {
        self.cells.len()
    }
    /// Cells per state.
    pub fn counts(&self) -> Counts {
        let mut counts = Counts {
            unloaded: self.cells.len() - self.active.len(),
            pinned: self.pinned.len(),
            ..Counts::default()
        };
        for id in &self.active {
            let e = &self.cells[id];
            match e.state {
                CellState::Unloaded => counts.unloaded += 1,
                CellState::Loading => counts.loading += 1,
                CellState::Loaded => counts.loaded += 1,
                CellState::Unloading => counts.unloading += 1,
            }
        }
        counts
    }

    // ---- requests ---------------------------------------------------------------------
    /// Keeps the cell wanted regardless of sources until [`unpin`](Self::unpin). Pinned cells
    /// are never evicted; a disabled layer still wins. Clears the failure history.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell.
    pub fn pin(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        entry.pinned = true;
        entry.failures = 0;
        entry.retry_at = 0;
        self.pinned.insert(id);
        Ok(())
    }
    /// Removes the pin.
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell.
    pub fn unpin(&mut self, id: CellId) -> Result<(), StreamError> {
        self.entry_mut(id)?.pinned = false;
        self.pinned.remove(&id);
        Ok(())
    }
    /// Clears the failure history so a failed cell may be retried.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell.
    pub fn reset_failures(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        entry.failures = 0;
        entry.retry_at = 0;
        Ok(())
    }
    /// Starts loading an `Unloaded` cell now, outside the budgets (for forced loads).
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell or one that is not `Unloaded`.
    pub fn force_begin_load(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        expect(entry.state, CellState::Unloaded, "force_begin_load", id)?;
        entry.state = CellState::Loading;
        self.active.insert(id);
        Ok(())
    }

    // ---- host reports -----------------------------------------------------------------
    /// `Loading -> Loaded`.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell or one that is not `Loading`.
    pub fn complete_load(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        expect(entry.state, CellState::Loading, "complete_load", id)?;
        entry.state = CellState::Loaded;
        entry.failures = 0;
        entry.retry_at = 0;
        Ok(())
    }
    /// `Loading -> Unloaded` after a failed load; retried after an exponential backoff
    /// (2, 4, 8 ... ticks, at most 32) and not at all after [`MAX_AUTO_RETRIES`] failures.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell or one that is not `Loading`.
    pub fn fail_load(&mut self, id: CellId) -> Result<(), StreamError> {
        let tick = self.tick;
        let entry = self.entry_mut(id)?;
        expect(entry.state, CellState::Loading, "fail_load", id)?;
        entry.state = CellState::Unloaded;
        entry.failures += 1;
        let backoff = (1u64 << entry.failures.min(6)).min(MAX_BACKOFF_TICKS);
        entry.retry_at = tick + backoff;
        self.active.remove(&id);
        Ok(())
    }
    /// `Unloading -> Unloaded`.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell or one that is not `Unloading`.
    pub fn complete_unload(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        expect(entry.state, CellState::Unloading, "complete_unload", id)?;
        entry.state = CellState::Unloaded;
        self.active.remove(&id);
        Ok(())
    }
    /// `Loaded -> Unloading` on request (for forced unloads); also drops the pin.
    ///
    ///
    /// # Errors
    /// [`StreamError`] for an unknown cell or one that is not `Loaded`.
    pub fn force_begin_unload(&mut self, id: CellId) -> Result<(), StreamError> {
        let entry = self.entry_mut(id)?;
        expect(entry.state, CellState::Loaded, "force_begin_unload", id)?;
        entry.state = CellState::Unloading;
        entry.pinned = false;
        self.pinned.remove(&id);
        Ok(())
    }

    fn entry_mut(&mut self, id: CellId) -> Result<&mut Entry, StreamError> {
        self.cells
            .get_mut(&id)
            .ok_or_else(|| StreamError(format!("unknown cell {}", id.key)))
    }

    // ---- planning ---------------------------------------------------------------------
    /// Decides this tick's transitions for `sources` and applies them to the state machine.
    pub fn plan(&mut self, sources: &[Source]) -> Plan {
        self.tick += 1;
        let (wanted, retained) = self.rank_cells(sources);

        let mut plan = Plan::default();
        for (id, entry) in &mut self.cells {
            if retained[id] {
                continue;
            }
            match entry.state {
                CellState::Loaded => {
                    entry.state = CellState::Unloading;
                    plan.start_unloads.push(*id);
                }
                CellState::Loading => {
                    entry.state = CellState::Unloaded;
                    self.active.remove(id);
                    plan.cancel_loads.push(*id);
                }
                _ => {}
            }
        }

        let candidates: Vec<(Rank, CellId)> = self
            .cells
            .iter()
            .filter(|(id, e)| e.state == CellState::Unloaded && wanted[id])
            .map(|(id, e)| (e.rank, *id))
            .collect();
        self.admit(plan, self.counts(), candidates)
    }

    fn admit(
        &mut self,
        mut plan: Plan,
        counts: Counts,
        mut candidates: Vec<(Rank, CellId)>,
    ) -> Plan {
        let mut occupancy =
            counts.loaded + counts.loading + counts.unloading - plan.start_unloads.len();
        let mut in_flight = counts.loading;

        while occupancy > self.limits.max_loaded {
            let Some(victim) = self.worst_loaded(None) else {
                break;
            };
            self.begin_evict(victim, &mut plan);
            occupancy -= 1;
        }

        candidates.sort();
        let mut skip_visible = false;
        let mut budget = TickBudget::new(self.limits.cells_per_tick, self.limits.bytes_per_tick);
        for (rank, id) in candidates {
            if skip_visible && !rank.outside_view {
                continue;
            }
            let bytes = self.cells[&id].bytes;
            if in_flight >= self.limits.max_in_flight || !budget.can_take(bytes) {
                break;
            }
            if occupancy >= self.limits.max_loaded {
                let Some(victim) = self.worst_loaded(Some(rank.residency())) else {
                    // An off-screen candidate later in the work order may still be nearer.
                    if rank.outside_view {
                        break;
                    }
                    skip_visible = true;
                    continue;
                };
                self.begin_evict(victim, &mut plan);
                occupancy -= 1;
            }
            budget.try_take(bytes);
            if let Some(entry) = self.cells.get_mut(&id) {
                entry.state = CellState::Loading;
            }
            self.active.insert(id);
            plan.start_loads.push(id);
            plan.bytes = plan.bytes.saturating_add(bytes);
            occupancy += 1;
            in_flight += 1;
        }
        plan
    }

    /// Ranks every cell against `sources` and returns which cells are wanted (may start
    /// loading) and which are retained (may stay loaded) this tick.
    fn rank_cells(
        &mut self,
        sources: &[Source],
    ) -> (BTreeMap<CellId, bool>, BTreeMap<CellId, bool>) {
        let tick = self.tick;
        let mut wanted = BTreeMap::new();
        let mut retained = BTreeMap::new();
        for (id, entry) in &mut self.cells {
            let enabled = self.layers[usize::from(id.layer.0)].enabled;
            let (load, keep) = entry.evaluate(self.grid, *id, sources, enabled, tick);
            retained.insert(*id, keep);
            wanted.insert(*id, load);
        }
        (wanted, retained)
    }

    /// The worst-ranked unpinned `Loaded` cell, which must rank strictly worse than `than`.
    fn worst_loaded(&self, than: Option<Rank>) -> Option<CellId> {
        self.active
            .iter()
            .map(|id| (id, &self.cells[id]))
            .filter(|(_, e)| e.state == CellState::Loaded && !e.pinned)
            .filter(|(_, e)| than.is_none_or(|rank| e.rank.residency() > rank))
            .max_by_key(|(id, e)| (e.rank.residency(), *id))
            .map(|(id, _)| *id)
    }

    fn begin_evict(&mut self, id: CellId, plan: &mut Plan) {
        if let Some(entry) = self.cells.get_mut(&id) {
            entry.state = CellState::Unloading;
        }
        plan.start_unloads.push(id);
    }
}

impl Entry {
    fn evaluate(
        &mut self,
        grid: Grid,
        id: CellId,
        sources: &[Source],
        enabled: bool,
        tick: u64,
    ) -> (bool, bool) {
        let (mut in_load, mut in_keep) = (false, false);
        let mut rank = Rank::NONE;
        for source in sources {
            let d = grid.distance(source.position, id.key);
            let keep = source.unload_radius.max(source.load_radius);
            if d <= source.load_radius {
                in_load = true;
            }
            if d <= keep {
                in_keep = true;
                let candidate = Rank {
                    neg_priority: -i64::from(source.priority),
                    outside_view: false,
                    distance: d,
                };
                if candidate < rank {
                    rank = candidate;
                }
            }
        }
        if self.pinned {
            rank = Rank::PINNED;
        }
        self.rank = rank;
        self.ranked_at = tick;
        let wanted = enabled
            && (in_load || self.pinned)
            && self.retry_at <= tick
            && (self.failures < MAX_AUTO_RETRIES || self.pinned);
        (wanted, enabled && (in_keep || self.pinned))
    }
}

fn sanitize(limits: Limits) -> Limits {
    Limits {
        cells_per_tick: limits.cells_per_tick.max(1),
        bytes_per_tick: limits.bytes_per_tick,
        max_in_flight: limits.max_in_flight.max(1),
        max_loaded: limits.max_loaded.max(1),
    }
}

fn expect(actual: CellState, wanted: CellState, call: &str, id: CellId) -> Result<(), StreamError> {
    if actual == wanted {
        Ok(())
    } else {
        Err(StreamError(format!(
            "{call}: cell {} is {actual:?}, expected {wanted:?}",
            id.key
        )))
    }
}
