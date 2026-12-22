//! Bounded telemetry: the `scripts` entry of the runtime snapshot.
use super::{STATUS_MAX_INSTANCES, STATUS_MAX_VARIABLES, ScriptState};
use bevy_ecs::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;

/// Telemetry for one instance.
#[derive(Clone, Debug, Serialize)]
pub struct InstanceStatus {
    /// Authored entity id.
    pub entity: String,
    /// Id of the graph or text script asset.
    pub graph: String,
    /// Whether the component is enabled.
    pub enabled: bool,
    /// Ticks the instance has run.
    pub ticks: u64,
    /// Set once the instance trapped and was disabled.
    pub fault: Option<FaultStatus>,
    /// Fuel spent in the last tick it ran.
    pub fuel_used: u64,
    /// Accounted state bytes.
    pub state_bytes: usize,
    /// Latent waits or timers pending.
    pub pending: usize,
    /// First variables, rendered (capped, long values cut).
    pub variables: BTreeMap<String, String>,
}

/// The trap that disabled an instance.
#[derive(Clone, Debug, Serialize)]
pub struct FaultStatus {
    /// Fault code.
    pub code: String,
    /// Where the script trapped, if known.
    pub site: Option<String>,
    /// Description of the trap.
    pub message: String,
    /// Runtime tick of the fault.
    pub tick: u64,
}

/// The `scripts` entry of the runtime snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct ScriptsStatus {
    /// Instances in the world, of which the first [`STATUS_MAX_INSTANCES`] by
    /// authored id are listed.
    pub total: usize,
    /// Listed instances, ordered by authored id.
    pub instances: Vec<InstanceStatus>,
    /// Traps since the runtime started.
    pub faults: u64,
    /// Instance ticks skipped because the global fuel budget ran out.
    pub skipped: u64,
}

/// Bounded telemetry; `None` when the world has no script instances.
pub fn status(world: &World) -> Option<ScriptsStatus> {
    let state = world.get_resource::<ScriptState>()?;
    if state.instances.is_empty() && state.text.len() == 0 {
        return None;
    }
    let mut instances: Vec<InstanceStatus> = state
        .instances
        .iter()
        .take(STATUS_MAX_INSTANCES)
        .map(|((id, _), instance)| {
            let debug = instance.instance.as_ref().map(|i| i.debug());
            InstanceStatus {
                entity: id.clone(),
                graph: instance.config.graph.clone(),
                enabled: instance.config.enabled,
                ticks: instance.ticks,
                fault: instance.fault.as_ref().map(|f| FaultStatus {
                    code: f.code.to_owned(),
                    site: f.site.clone(),
                    message: f.message.clone(),
                    tick: f.tick,
                }),
                fuel_used: instance.last_fuel_used,
                state_bytes: debug.as_ref().map_or(0, |d| d.state_bytes),
                pending: debug.as_ref().map_or(0, |d| d.pending),
                variables: debug
                    .map(|d| d.variables.into_iter().take(STATUS_MAX_VARIABLES).collect())
                    .unwrap_or_default(),
            }
        })
        .collect();
    instances.extend(state.text.status());
    instances.sort_by(|a, b| a.entity.cmp(&b.entity).then(a.graph.cmp(&b.graph)));
    instances.truncate(STATUS_MAX_INSTANCES);
    Some(ScriptsStatus {
        total: state.instances.len() + state.text.len(),
        instances,
        faults: state.faults + state.text.faults(),
        skipped: state.skipped + state.text.skipped(),
    })
}
