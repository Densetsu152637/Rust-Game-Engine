//! The script runtime service: one resource owning every `engine.ScriptGraph`
//! instance, stepped immediately before the AI services.
use super::{builtins, component::ScriptGraph, text::TextState};
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_ai::SplitMix64;
use engine_script::{Capabilities, HostRegistry, ScriptInstance, graph::Program};
use std::{collections::BTreeMap, sync::Arc};

mod components;
mod host;
mod instance;
mod reload;
mod telemetry;
mod tick;

use components::{sync, verify_functions};
pub(super) use host::WorldHost;
use instance::stop_instance;
pub use reload::reload_asset;
pub use telemetry::{FaultStatus, InstanceStatus, ScriptsStatus, status};
use tick::step_inner;

/// Most instances one runtime supports.
pub const MAX_INSTANCES: usize = 1024;
/// Fuel all instances together may spend per tick.
pub const GLOBAL_FUEL_PER_TICK: u64 = 2_000_000;
/// Most delivered events one instance handles per tick.
pub const MAX_EVENTS_PER_INSTANCE: usize = 64;
/// Instances listed in telemetry.
pub const STATUS_MAX_INSTANCES: usize = 32;
const STATUS_MAX_VARIABLES: usize = 16;

/// Name of the event emitted when an instance faults.
pub const EVENT_FAULTED: &str = "script.faulted";

struct FaultRecord {
    code: &'static str,
    site: Option<String>,
    message: String,
    tick: u64,
}

struct Instance {
    config: ScriptGraph,
    caps: Capabilities,
    /// `None` while disabled or after a fault.
    instance: Option<Box<dyn ScriptInstance>>,
    rng: SplitMix64,
    started: bool,
    fault: Option<FaultRecord>,
    ticks: u64,
    last_fuel_used: u64,
}

/// Every instance, the compiled programs and the host function registry.
#[derive(Resource)]
pub struct ScriptState {
    pub(super) registry: HostRegistry<World>,
    programs: BTreeMap<String, Arc<Program>>,
    instances: BTreeMap<(String, Entity), Instance>,
    reload: BTreeMap<String, Arc<Program>>,
    text: TextState,
    ticks: u64,
    faults: u64,
    skipped: u64,
}

impl ScriptState {
    pub(super) fn new() -> Result<Self> {
        let mut registry = HostRegistry::new();
        builtins::register_builtins(&mut registry)?;
        Ok(Self {
            registry,
            programs: BTreeMap::new(),
            instances: BTreeMap::new(),
            reload: BTreeMap::new(),
            text: TextState::new(),
            ticks: 0,
            faults: 0,
            skipped: 0,
        })
    }
}

fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

/// Brings the service in line with the world's components and checks that every
/// declared function has a matching native implementation.
pub fn prepare(world: &mut World) -> Result<()> {
    with_state(world, |world, state| {
        verify_functions(world, state)?;
        let mut fuel = GLOBAL_FUEL_PER_TICK;
        sync(world, state, &mut fuel)?;
        state
            .text
            .sync(world, &state.registry, state.instances.len(), &mut fuel)
    })
}

/// Runs every instance once. Called once per runtime tick, before `ai::step`.
pub fn step(world: &mut World, dt: f32) -> Result<()> {
    with_state(world, |world, state| step_inner(world, state, dt))
}

/// Stops every instance (running `on_stop`). Called when the runtime stops.
pub fn shutdown(world: &mut World) {
    let Some(mut state) = world.remove_resource::<ScriptState>() else {
        return;
    };
    let mut fuel = GLOBAL_FUEL_PER_TICK;
    for ((_, entity), mut instance) in std::mem::take(&mut state.instances) {
        let _ = stop_instance(world, &state.registry, entity, &mut instance, &mut fuel);
    }
    state.text.shutdown(world, &state.registry, &mut fuel);
    world.insert_resource(state);
}

fn with_state(
    world: &mut World,
    run: impl FnOnce(&mut World, &mut ScriptState) -> Result<()>,
) -> Result<()> {
    let Some(mut state) = world.remove_resource::<ScriptState>() else {
        return Ok(());
    };
    let result = run(world, &mut state);
    world.insert_resource(state);
    result
}
