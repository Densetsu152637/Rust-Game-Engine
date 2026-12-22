//! Keeping the instances in line with the world's components and declared functions.
use super::{
    MAX_INSTANCES, ScriptState,
    instance::{build_instance, build_instance_with_program, stop_instance},
    invalid,
};
use crate::scripting::{
    builtins::{self, authored_id},
    component::ScriptGraph,
};
use crate::{Result, runtime::ProjectResource};
use bevy_ecs::prelude::*;
use engine_script::codes;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn verify_functions(world: &World, state: &ScriptState) -> Result<()> {
    let Some(project) = world.get_resource::<ProjectResource>() else {
        return Ok(());
    };
    for declaration in &project.0.script_functions {
        match state.registry.resolve(&declaration.name) {
            None => {
                return Err(invalid(
                    codes::FUNCTION_UNREGISTERED,
                    format!(
                        "script function {} is declared in scriptFunctions but not registered; call register_script_fn before start",
                        declaration.name
                    ),
                ));
            }
            Some((_, sig)) if *sig != declaration.sig() => {
                return Err(invalid(
                    codes::FUNCTION_SIGNATURE,
                    format!(
                        "script function {} is registered with a signature that differs from its declaration",
                        declaration.name
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn authored_key(world: &World, entity: Entity) -> (String, Entity) {
    (authored_id(world, entity), entity)
}

pub(super) fn sync(world: &mut World, state: &mut ScriptState, fuel: &mut u64) -> Result<()> {
    let configs: BTreeMap<(String, Entity), ScriptGraph> = crate::walk::with::<ScriptGraph>(world)
        .filter_map(|e| {
            e.get::<ScriptGraph>()
                .cloned()
                .map(|c| (authored_key(world, e.id()), c))
        })
        .collect();
    if configs.len() > MAX_INSTANCES {
        return Err(invalid(
            "script.capacity",
            format!("more than {MAX_INSTANCES} script instances"),
        ));
    }
    // A component may change after reload_asset checked its overrides. Recheck
    // every pending candidate against the current world before any Stop handler
    // runs. An incompatible candidate is cancelled; the old program remains.
    let mut rejected = Vec::new();
    for (id, program) in &state.reload {
        for config in configs
            .values()
            .filter(|config| config.graph == id.as_str() && config.enabled)
        {
            if let Err(error) = program.instantiate(&config.variables) {
                rejected.push((id.clone(), error));
                break;
            }
        }
    }
    for (id, error) in rejected {
        state.reload.remove(&id);
        if let Some(mut log) = world.get_resource_mut::<crate::runtime::RuntimeLog>()
            && log.0.len() < builtins::MAX_RUNTIME_LOG
        {
            log.0.push(format!(
                "script: pending reload {id} rejected after component change: {error}"
            ));
        }
    }
    // Validate every new/changed instance before stopping any last-good one.
    let mut replacements = Vec::new();
    for (key, config) in &configs {
        if state
            .instances
            .get(key)
            .is_some_and(|existing| existing.config == *config)
        {
            continue;
        }
        let instance = match state.reload.get(&config.graph) {
            Some(program) => build_instance_with_program(config.clone(), Some(program))?,
            None => build_instance(world, state, config.clone())?,
        };
        replacements.push((key.clone(), instance));
    }
    let removed: Vec<(String, Entity)> = state
        .instances
        .keys()
        .filter(|k| !configs.contains_key(*k))
        .cloned()
        .collect();
    for key in removed {
        if let Some(mut instance) = state.instances.remove(&key) {
            // No handler runs for a despawned entity.
            if world.get_entity(key.1).is_ok() {
                let _ = stop_instance(world, &state.registry, key.1, &mut instance, fuel);
            }
        }
    }
    for (key, instance) in replacements {
        if let Some(mut old) = state.instances.remove(&key) {
            let _ = stop_instance(world, &state.registry, key.1, &mut old, fuel);
        }
        state.instances.insert(key, instance);
    }
    prune(state);
    Ok(())
}

pub(super) fn prune(state: &mut ScriptState) {
    let used: BTreeSet<&str> = state
        .instances
        .values()
        .map(|i| i.config.graph.as_str())
        .collect();
    state.programs.retain(|id, _| used.contains(id.as_str()));
}
