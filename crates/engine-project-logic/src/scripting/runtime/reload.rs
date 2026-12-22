//! Hot reload: candidate programs applied at the next tick boundary.
use super::{
    ScriptState,
    instance::{build_instance_with_program, stop_instance},
    invalid,
};
use crate::scripting::{check::compile_program, component::ScriptGraph};
use crate::{Result, runtime::ProjectResource};
use bevy_ecs::prelude::*;
use std::sync::Arc;

pub(super) fn apply_reloads(
    world: &mut World,
    state: &mut ScriptState,
    fuel: &mut u64,
) -> Result<()> {
    if state.reload.is_empty() {
        return Ok(());
    }
    let configs: Vec<((String, Entity), ScriptGraph)> = state
        .instances
        .iter()
        .filter(|(_, i)| state.reload.contains_key(&i.config.graph))
        .map(|(key, instance)| (key.clone(), instance.config.clone()))
        .collect();
    let mut replacements = Vec::with_capacity(configs.len());
    for (key, config) in configs {
        let program = &state.reload[&config.graph];
        replacements.push((key, build_instance_with_program(config, Some(program))?));
    }
    for (key, fresh) in replacements {
        let Some(mut old) = state.instances.remove(&key) else {
            continue;
        };
        let _ = stop_instance(world, &state.registry, key.1, &mut old, fuel);
        state.instances.insert(key, fresh);
    }
    for (id, program) in std::mem::take(&mut state.reload) {
        state.programs.insert(id, program);
    }
    Ok(())
}

/// Compiles `id` as a candidate and, on success, makes it the program of every
/// affected instance at the next tick boundary. On failure the last good program
/// stays and the error is returned.
///
/// # Errors
/// `script.unavailable` without a script service, the compile errors of the asset,
/// `script.component.invalid` for an affected component, and the instantiation errors of
/// an affected instance. With the `text-scripting` feature off, a `text_script` asset
/// fails with `script.text.disabled`.
///
/// # Panics
/// If the world has a script service but no `ProjectResource`, which a project runtime
/// always has, or if a built-in script signature were invalid (a programming error).
pub fn reload_asset(world: &mut World, id: &str) -> Result<()> {
    let Some(mut state) = world.remove_resource::<ScriptState>() else {
        return Err(invalid(
            "script.unavailable",
            "the runtime has no script service",
        ));
    };
    let result = (|| {
        let project = Arc::clone(&world.resource::<ProjectResource>().0);
        if project
            .assets
            .get(id)
            .is_some_and(|asset| asset.kind == "text_script")
        {
            return state.text.reload(world, &state.registry, id);
        }
        let program = compile_program(&project, &state.registry, id)?;
        for instance in state.instances.values().filter(|i| i.config.graph == id) {
            instance.config.check_shape()?;
            if instance.config.enabled {
                program
                    .instantiate(&instance.config.variables)
                    .map_err(|e| invalid(e.code, e.message))?;
            }
        }
        state.reload.insert(id.to_owned(), program);
        Ok(())
    })();
    world.insert_resource(state);
    result
}
