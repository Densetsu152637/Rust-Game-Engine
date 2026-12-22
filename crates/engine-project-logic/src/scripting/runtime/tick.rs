//! One runtime tick: every instance's triggers and fault handling.
use super::{
    EVENT_FAULTED, FaultRecord, GLOBAL_FUEL_PER_TICK, Instance, MAX_EVENTS_PER_INSTANCE,
    ScriptState, TickContext, WorldHost,
    components::{prune, sync},
    instance::{begin_run, end_run},
    invalid,
    reload::apply_reloads,
};
use crate::scripting::{
    builtins::{ScriptRun, authored_id, fault_payload},
    component::FaultPolicy,
};
use crate::{EngineEvent, Result, events::DeliveredEvents};
use bevy_ecs::prelude::*;
use engine_script::{Budget, EntityRef, Fault, Trigger};
use std::collections::BTreeSet;

pub(super) fn step_inner(world: &mut World, state: &mut ScriptState, dt: f32) -> Result<()> {
    state.ticks += 1;
    {
        let mut run = world.resource_mut::<ScriptRun>();
        run.global_emits = 0;
    }
    let mut global_fuel = GLOBAL_FUEL_PER_TICK;
    sync(world, state, &mut global_fuel)?;
    apply_reloads(world, state, &mut global_fuel)?;
    prune(state);
    let delivered: Vec<EngineEvent> = world
        .get_resource::<DeliveredEvents>()
        .map(|d| d.0.clone())
        .unwrap_or_default();
    let time = state.ticks as f64 * f64::from(dt);
    let context = TickContext {
        dt,
        time,
        delivered: &delivered,
        tick: state.ticks,
    };
    let keys: Vec<(String, Entity)> = state.instances.keys().cloned().collect();
    for key in keys {
        let Some(mut instance) = state.instances.remove(&key) else {
            continue;
        };
        let result = tick_instance(
            world,
            state,
            key.1,
            &mut instance,
            context,
            &mut global_fuel,
        );
        state.instances.insert(key, instance);
        result?;
    }
    state.text.step(
        world,
        &state.registry,
        state.instances.len(),
        context,
        &mut global_fuel,
    )
}

fn tick_instance(
    world: &mut World,
    state: &mut ScriptState,
    entity: Entity,
    instance: &mut Instance,
    context: TickContext<'_>,
    global_fuel: &mut u64,
) -> Result<()> {
    let Some(mut running) = instance.instance.take() else {
        return Ok(());
    };
    if *global_fuel == 0 {
        state.skipped += 1;
        instance.instance = Some(running);
        return Ok(());
    }
    let mut budget = Budget::with_fuel(instance.config.fuel_per_tick);
    budget.fuel = budget.fuel.min(*global_fuel);
    let start_fuel = budget.fuel;
    instance.ticks += 1;
    world.resource_mut::<ScriptRun>().instance_emits = 0;

    let subscriptions: BTreeSet<String> = running.subscriptions().iter().cloned().collect();
    let mut triggers: Vec<Option<&EngineEvent>> = Vec::new();
    if !instance.started {
        instance.started = true;
        triggers.push(None);
    }
    let mine = |e: &&EngineEvent| {
        (e.target == Some(entity) || e.target.is_none()) && subscriptions.contains(&e.name)
    };
    triggers.extend(
        context
            .delivered
            .iter()
            .filter(mine)
            .take(MAX_EVENTS_PER_INSTANCE)
            .map(Some),
    );

    let mut outcome: Result<()> = Ok(());
    let mut fault: Option<Fault> = None;
    let mut sequence: Vec<Trigger<'_>> = Vec::new();
    for entry in &triggers {
        match entry {
            None => sequence.push(Trigger::Start),
            Some(event) => sequence.push(Trigger::Event {
                name: &event.name,
                payload: &event.payload,
                source: event.source.map(|e| EntityRef(e.to_bits())),
            }),
        }
    }
    sequence.push(Trigger::Update { dt: context.dt });
    for trigger in &sequence {
        begin_run(world, instance, context.time);
        let result = {
            let mut host = WorldHost {
                world,
                registry: &state.registry,
                caps: &instance.caps,
                entity,
            };
            running.handle(trigger, &mut host, &mut budget)
        };
        let ok = result.is_ok();
        if let Err(error) = end_run(world, instance, ok) {
            outcome = Err(error);
            break;
        }
        if let Err(f) = result {
            fault = Some(f);
            break;
        }
    }
    let used = start_fuel.saturating_sub(budget.fuel);
    instance.last_fuel_used = used;
    *global_fuel = global_fuel.saturating_sub(used);
    match fault {
        None => instance.instance = Some(running),
        Some(fault) => {
            // The faulted instance is dropped: its state is undefined after a trap.
            outcome = outcome.and(record_fault(world, state, entity, instance, &fault));
        }
    }
    outcome
}

fn record_fault(
    world: &mut World,
    state: &mut ScriptState,
    entity: Entity,
    instance: &mut Instance,
    fault: &Fault,
) -> Result<()> {
    let site = fault.site.as_ref().map(ToString::to_string);
    let message = fault.trap.message();
    state.faults += 1;
    instance.fault = Some(FaultRecord {
        code: fault.code(),
        site: site.clone(),
        message: message.clone(),
        tick: state.ticks,
    });
    let id = authored_id(world, entity);
    if let Some(mut log) = world.get_resource_mut::<crate::runtime::RuntimeLog>() {
        log.0.push(format!(
            "script: {id} faulted: {} ({})",
            fault.code(),
            site.as_deref().unwrap_or("unknown site")
        ));
    }
    let event = EngineEvent {
        name: EVENT_FAULTED.to_owned(),
        source: None,
        target: Some(entity),
        payload: fault_payload(&instance.config.graph, fault.code(), site, &message),
    };
    // A full event queue must not hide the fault: it is in telemetry and the log.
    let _ = crate::emit_events(world, vec![event]);
    match instance.config.fault_policy {
        FaultPolicy::Disable => Ok(()),
        FaultPolicy::StopRuntime => Err(invalid(
            fault.code(),
            format!("script {} faulted: {fault}", instance.config.graph),
        )),
    }
}
