//! Building, running and stopping one graph instance.
use super::{Instance, ScriptState, WorldHost, invalid};
use crate::scripting::{
    builtins::{self, ScriptRun},
    check::compile_program,
    component::ScriptGraph,
};
use crate::{Result, runtime::ProjectResource};
use bevy_ecs::prelude::*;
use engine_ai::SplitMix64;
use engine_script::{Budget, HostRegistry, ScriptInstance, Trigger, graph::Program};
use std::sync::Arc;

fn program_for(world: &World, state: &mut ScriptState, id: &str) -> Result<Arc<Program>> {
    if let Some(program) = state.programs.get(id) {
        return Ok(Arc::clone(program));
    }
    let project = &world.resource::<ProjectResource>().0;
    let program = compile_program(project, &state.registry, id)?;
    state.programs.insert(id.to_owned(), Arc::clone(&program));
    Ok(program)
}

pub(super) fn build_instance(
    world: &World,
    state: &mut ScriptState,
    config: ScriptGraph,
) -> Result<Instance> {
    config.check_shape()?;
    let program = if config.enabled {
        Some(program_for(world, state, &config.graph)?)
    } else {
        None
    };
    build_instance_with_program(config, program.as_ref())
}

pub(super) fn build_instance_with_program(
    config: ScriptGraph,
    program: Option<&Arc<Program>>,
) -> Result<Instance> {
    config.check_shape()?;
    let instance: Option<Box<dyn ScriptInstance>> = if config.enabled {
        let program =
            program.ok_or_else(|| invalid("script.graph.missing", "no compiled program"))?;
        Some(Box::new(
            program
                .instantiate(&config.variables)
                .map_err(|e| invalid(e.code, e.message))?,
        ))
    } else {
        None
    };
    Ok(Instance {
        caps: config.capabilities.to_runtime(),
        rng: SplitMix64::new(config.seed),
        config,
        instance,
        started: false,
        fault: None,
        ticks: 0,
        last_fuel_used: 0,
    })
}

/// Runs `on_stop` for a live instance and discards it. Faults while stopping are
/// logged, never raised.
pub(super) fn stop_instance(
    world: &mut World,
    registry: &HostRegistry<World>,
    entity: Entity,
    instance: &mut Instance,
    global_fuel: &mut u64,
) -> Result<()> {
    let Some(mut running) = instance.instance.take() else {
        return Ok(());
    };
    if !instance.started {
        return Ok(());
    }
    if *global_fuel == 0 {
        if let Some(mut log) = world.get_resource_mut::<crate::runtime::RuntimeLog>()
            && log.0.len() < builtins::MAX_RUNTIME_LOG
        {
            log.0
                .push("script: on_stop skipped (global fuel exhausted)".into());
        }
        return Ok(());
    }
    let mut budget = Budget::with_fuel(instance.config.fuel_per_tick);
    budget.fuel = budget.fuel.min(*global_fuel);
    let start_fuel = budget.fuel;
    begin_run(world, instance, 0.0);
    let result = {
        let mut host = WorldHost {
            world,
            registry,
            caps: &instance.caps,
            entity,
        };
        running.handle(&Trigger::Stop, &mut host, &mut budget)
    };
    *global_fuel = global_fuel.saturating_sub(start_fuel.saturating_sub(budget.fuel));
    end_run(world, instance, result.is_ok())?;
    if let Err(fault) = result
        && let Some(mut log) = world.get_resource_mut::<crate::runtime::RuntimeLog>()
    {
        log.0.push(format!("script: on_stop faulted: {fault}"));
    }
    Ok(())
}

pub(super) fn begin_run(world: &mut World, instance: &mut Instance, time: f64) {
    let mut run = world.resource_mut::<ScriptRun>();
    run.clear_run();
    run.rng = std::mem::replace(&mut instance.rng, SplitMix64::new(0));
    run.time = time;
}

/// Commits or discards the run and takes the instance's RNG state back.
pub(super) fn end_run(world: &mut World, instance: &mut Instance, ok: bool) -> Result<()> {
    instance.rng = std::mem::replace(
        &mut world.resource_mut::<ScriptRun>().rng,
        SplitMix64::new(0),
    );
    if ok {
        let result = builtins::commit(world);
        if result.is_err() {
            world.resource_mut::<ScriptRun>().clear_run();
        }
        result
    } else {
        world.resource_mut::<ScriptRun>().clear_run();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::runtime::GLOBAL_FUEL_PER_TICK;
    use engine_script::{Capabilities, Fault, InstanceDebug, ScriptHost};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct StopBurner(Arc<AtomicUsize>);

    impl ScriptInstance for StopBurner {
        fn handle(
            &mut self,
            trigger: &Trigger<'_>,
            _host: &mut dyn ScriptHost,
            budget: &mut Budget,
        ) -> std::result::Result<(), Fault> {
            assert!(matches!(trigger, Trigger::Stop));
            self.0.fetch_add(1, Ordering::Relaxed);
            budget
                .charge(1_000_000)
                .map_err(|trap| Fault { trap, site: None })
        }
        fn subscriptions(&self) -> &[String] {
            &[]
        }
        fn debug(&self) -> InstanceDebug {
            InstanceDebug::default()
        }
    }

    #[test]
    fn stop_handlers_share_one_global_fuel_budget() {
        let mut world = World::new();
        world.insert_resource(ScriptRun::default());
        let entity = world.spawn_empty().id();
        let calls = Arc::new(AtomicUsize::new(0));
        let registry = HostRegistry::new();
        let mut fuel = GLOBAL_FUEL_PER_TICK;
        for _ in 0..3 {
            let mut instance = Instance {
                config: ScriptGraph {
                    fuel_per_tick: 1_000_000,
                    ..ScriptGraph::default()
                },
                caps: Capabilities::default(),
                instance: Some(Box::new(StopBurner(Arc::clone(&calls)))),
                rng: SplitMix64::new(0),
                started: true,
                fault: None,
                ticks: 0,
                last_fuel_used: 0,
            };
            stop_instance(&mut world, &registry, entity, &mut instance, &mut fuel).unwrap();
            assert!(instance.instance.is_none());
        }
        assert_eq!(fuel, 0);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }
}
