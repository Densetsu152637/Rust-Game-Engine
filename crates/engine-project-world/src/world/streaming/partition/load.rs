//! Cell content: background and forced reads, applying a finished read to the world under the
//! per-tick budget, and unloading.
use super::proxy::remove_proxy;
use super::reconcile::{despawn_cell, despawn_owned};
use super::{
    EVENT_CELL_FAILED, EVENT_CELL_LOADED, EVENT_CELL_UNLOADED, JobResult, Partition, StreamedCell,
    emit, origin_of,
};
use crate::runtime::{EntityLookup, ProjectResource};
use crate::world::streaming::component::WorldPartition;
use crate::world::streaming::status::clip;
use crate::{EngineEvent, Error, Result, Scene};
use bevy_ecs::prelude::*;
use engine_streaming::{CellId, CellState, TickBudget};
use serde_json::json;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

const MAX_CELL_ENTITIES: usize = 65_536;

fn read_cell(root: &Path, file: &str) -> std::result::Result<Scene, String> {
    crate::load_scene(root, Path::new(file)).map_err(|e| e.to_string())
}

pub(super) fn begin_load(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    synchronous: bool,
) {
    let root: PathBuf = world.resource::<ProjectResource>().0.root.clone();
    let Some(file) = partition.cells.get(&id).map(|c| c.file.clone()) else {
        return;
    };
    partition.next_generation += 1;
    let generation = partition.next_generation;
    partition.running.insert(id, generation);
    if synchronous {
        let scene = read_cell(&root, &file);
        partition.ready.insert(
            id,
            JobResult {
                id,
                generation,
                scene,
            },
        );
        return;
    }
    let tx = partition.tx.clone();
    let spawned = std::thread::Builder::new()
        .name("engine-streaming".into())
        .spawn(move || {
            let scene = catch_unwind(AssertUnwindSafe(|| read_cell(&root, &file)))
                .unwrap_or_else(|_| Err("cell reader panicked".into()));
            let _ = tx.send(JobResult {
                id,
                generation,
                scene,
            });
        });
    if spawned.is_err() {
        partition.ready.insert(
            id,
            JobResult {
                id,
                generation,
                scene: Err("could not start a reader thread".into()),
            },
        );
    }
}

pub(super) fn drain_results(partition: &mut Partition) {
    let Ok(receiver) = partition.rx.lock() else {
        return;
    };
    while let Ok(result) = receiver.try_recv() {
        if partition.running.get(&result.id) == Some(&result.generation) {
            partition.ready.insert(result.id, result);
        }
    }
}

pub(super) fn apply_ready(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    origin: [f64; 3],
    events: &mut Vec<EngineEvent>,
) {
    let mut order: Vec<CellId> = partition.ready.keys().copied().collect();
    order.sort_by_key(|id| (partition.streamer.rank(*id), *id));
    let limits = partition.streamer.limits();
    let mut budget = TickBudget::new(
        limits.cells_per_tick.min(component.loads_per_tick as usize),
        limits.bytes_per_tick,
    );
    for id in order {
        let bytes = partition.streamer.bytes(id).unwrap_or(1);
        if !budget.try_take(bytes) {
            break;
        }
        let Some(result) = partition.ready.remove(&id) else {
            continue;
        };
        partition.running.remove(&id);
        let _ = complete(world, partition, id, result.scene, origin, events);
        partition.stats.bytes += bytes;
    }
}

/// Applies a finished read (or its failure) to a `Loading` cell.
fn complete(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    scene: std::result::Result<Scene, String>,
    origin: [f64; 3],
    events: &mut Vec<EngineEvent>,
) -> std::result::Result<(), String> {
    let outcome = scene.and_then(|scene| apply_cell(world, partition, id, scene, origin));
    let label = partition.cell_label(id);
    match outcome {
        Ok(()) => {
            let _ = partition.streamer.complete_load(id);
            partition.stats.applied += 1;
            partition.stats.total_loaded += 1;
            events.push(cell_event(partition, id, EVENT_CELL_LOADED, None));
            Ok(())
        }
        Err(message) => {
            let _ = partition.streamer.fail_load(id);
            partition.stats.total_failed += 1;
            partition.note(world, format!("cell {label}: {message}"));
            events.push(cell_event(partition, id, EVENT_CELL_FAILED, Some(&message)));
            Err(message)
        }
    }
}

fn cell_event(partition: &Partition, id: CellId, name: &str, error: Option<&str>) -> EngineEvent {
    let mut payload = json!({
        "partition": partition.id,
        "cell": id.key.0,
        "layer": partition.cells.get(&id).map(|c| c.layer.as_str()).unwrap_or_default(),
        "entities": partition.cells.get(&id).map_or(0, |c| c.spawned.len()),
    });
    if let Some(error) = error {
        payload["error"] = json!(clip(error.to_owned()));
    }
    EngineEvent {
        name: name.into(),
        source: Some(partition.entity),
        target: None,
        payload,
    }
}

/// Spawns a cell's entities: roots are shifted from cell-local to world-local space in f64.
fn apply_cell(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    scene: Scene,
    origin: [f64; 3],
) -> std::result::Result<(), String> {
    if scene.entities.len() > MAX_CELL_ENTITIES {
        return Err(format!(
            "{} entities exceed the cell limit",
            scene.entities.len()
        ));
    }
    // The same semantic checks as project validation, so a cell holding an invalid feature
    // component (missing terrain asset, empty tileset, ...) fails locally and spawns nothing.
    {
        let project = world.resource::<ProjectResource>().0.clone();
        project
            .validate_feature_components(&scene)
            .map_err(|e| e.to_string())?;
    }
    {
        let lookup = world.resource::<EntityLookup>();
        let own: BTreeSet<&str> = scene.entities.iter().map(|e| e.id.as_str()).collect();
        for entity in &scene.entities {
            if lookup.0.contains_key(&entity.id) {
                return Err(format!(
                    "entity id `{}` already exists in the world",
                    entity.id
                ));
            }
            if let Some(parent) = &entity.parent
                && !own.contains(parent.as_str())
                && !lookup.0.contains_key(parent)
            {
                return Err(format!(
                    "entity `{}` has unknown parent `{parent}`",
                    entity.id
                ));
            }
        }
    }
    let cell_origin = partition.streamer.grid().origin(id.key);
    let shift: [f64; 3] = std::array::from_fn(|i| cell_origin[i] - origin[i]);
    let (layer, key) = (partition.cells[&id].layer.clone(), id.key.0);
    let mut spawned = Vec::with_capacity(scene.entities.len());
    let mut authored_all = Vec::with_capacity(scene.entities.len());
    for mut authored in scene.entities {
        if authored.parent.is_none()
            && let Some(transform) = authored.components.transform.as_mut()
        {
            for (position, shift) in transform.position.iter_mut().zip(shift) {
                *position = (f64::from(*position) + shift) as f32;
            }
        }
        let entity = crate::runtime::spawn(world, &authored);
        world.entity_mut(entity).insert(StreamedCell {
            partition: partition.id.clone(),
            key,
            layer: layer.clone(),
            proxy: false,
        });
        spawned.push((authored.id.clone(), entity));
        authored_all.push(authored);
    }
    if authored_all.iter().any(|e| !e.components.custom.is_empty()) {
        let catalog = world
            .resource::<ProjectResource>()
            .0
            .component_catalog
            .clone();
        let hydrate_scene = Scene {
            schema: 1,
            baked_lights: None,
            id: format!("streaming:{}", partition.id),
            entities: authored_all,
            source: PathBuf::new(),
        };
        if let Err(error) = crate::catalog::hydrate(world, &hydrate_scene, &catalog) {
            for (entity_id, entity) in spawned {
                despawn_owned(world, &entity_id, entity);
            }
            return Err(format!("component hydration failed: {error}"));
        }
    }
    if let Some(cell) = partition.cells.get_mut(&id) {
        cell.spawned = spawned;
    }
    Ok(())
}

pub(super) fn unload(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    events: &mut Vec<EngineEvent>,
) {
    let count = despawn_cell(world, partition, id);
    let _ = partition.streamer.complete_unload(id);
    partition.stats.total_unloaded += 1;
    let mut event = cell_event(partition, id, EVENT_CELL_UNLOADED, None);
    event.payload["entities"] = json!(count);
    events.push(event);
}

/// Reads and applies one cell right now, outside every budget.
pub(in crate::world::streaming) fn force_load(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
) -> Result<Vec<EngineEvent>> {
    let mut events = Vec::new();
    match partition.streamer.state(id) {
        Some(CellState::Loaded) => return Ok(events),
        Some(CellState::Unloaded) => {
            partition
                .streamer
                .force_begin_load(id)
                .map_err(|e| Error::new("streaming.cell.state", e.0))?;
        }
        Some(CellState::Loading) => {
            partition.running.remove(&id);
            partition.ready.remove(&id);
        }
        _ => {
            return Err(Error::new(
                "streaming.cell.state",
                "the cell is not in a loadable state",
            ));
        }
    }
    let root = world.resource::<ProjectResource>().0.root.clone();
    let file = partition.cells[&id].file.clone();
    let scene = read_cell(&root, &file);
    let origin = origin_of(world);
    let result = complete(world, partition, id, scene, origin, &mut events);
    remove_proxy(world, partition, id);
    match result {
        Ok(()) => Ok(events),
        Err(message) => {
            emit(world, events);
            Err(Error::new("streaming.cell.load", message))
        }
    }
}
