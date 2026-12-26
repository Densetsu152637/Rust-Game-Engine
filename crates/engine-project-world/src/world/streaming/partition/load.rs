//! Cell content: background and forced reads, applying a finished read to the world under the
//! per-tick budget, and unloading.
use super::decode::{MAX_ENTITIES, Outcome, READ_WINDOW, Reservation, Source};
use super::proxy::remove_proxy;
use super::reconcile::{despawn_cell, despawn_owned};
use super::workers::Job;
use super::{
    EVENT_CELL_FAILED, EVENT_CELL_LOADED, EVENT_CELL_UNLOADED, Partition, StreamedCell, emit,
    origin_of,
};
use crate::runtime::{EntityLookup, ProjectResource};
use crate::world::streaming::component::WorldPartition;
use crate::world::streaming::status::clip;
use crate::{EngineEvent, Error, Result, Scene};
use bevy_ecs::prelude::*;
use engine_cpu::io::{self, IoError, Priority};
use engine_streaming::{CellId, CellState, Streamer, TickBudget};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn blocking_read(root: PathBuf, file: String) -> std::result::Result<Outcome, IoError> {
    let _reservation = Reservation::acquire(Priority::Urgent)?;
    let source = io::run(Priority::Urgent, READ_WINDOW, move || {
        Source::read(&root, file.into())
    })?;
    // Explicit synchronous callers decode after the disk worker has returned.
    Ok(source.and_then(Source::parse))
}

fn sync_job(result: std::result::Result<Outcome, IoError>) -> Job {
    match result {
        Ok(scene) => Job::inline(scene),
        Err(IoError::Busy) => Job::Pending,
        Err(error) => Job::inline(Err(error.to_string())),
    }
}

pub(super) fn begin_load(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
    synchronous: bool,
) {
    let job = if synchronous {
        let root = &world.resource::<ProjectResource>().0.root;
        sync_job(blocking_read(
            root.clone(),
            partition.cells[&id].file.clone(),
        ))
    } else {
        Job::default()
    };
    partition.running.insert(id, job);
}

/// A pending read ends the ready prefix, so slower reads retain their place in rank order.
fn application_order(streamer: &Streamer, jobs: &BTreeMap<CellId, Job>) -> Vec<CellId> {
    let mut order: Vec<_> = jobs.keys().copied().collect();
    order.sort_unstable_by_key(|id| (streamer.rank(*id), *id));
    order
}

fn take_next(
    jobs: &mut BTreeMap<CellId, Job>,
    id: CellId,
) -> Option<std::result::Result<Scene, String>> {
    let result = jobs.get_mut(&id)?.take()?;
    jobs.remove(&id);
    Some(result)
}

pub(super) fn apply_ready(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    origin: [f64; 3],
    events: &mut Vec<EngineEvent>,
) {
    // Transfer completed scenes into the streamer's bounded in-flight set.
    // Holding disk credits behind a newly promoted pending cell can deadlock it.
    partition.running.values_mut().for_each(Job::collect);
    let order = application_order(&partition.streamer, &partition.running);
    let limits = partition.streamer.limits();
    let mut budget = TickBudget::new(
        limits.cells_per_tick.min(component.loads_per_tick as usize),
        limits.bytes_per_tick,
    );
    for id in order {
        let bytes = partition.streamer.bytes(id).unwrap_or(1);
        if !budget.can_take(bytes) {
            break;
        }
        // A slower higher-priority read must not lose an entity-id conflict to a faster
        // lower-priority one. Poll the ranked prefix without waiting for the next result.
        let Some(scene) = take_next(&mut partition.running, id) else {
            break;
        };
        budget.try_take(bytes);
        let _ = complete(world, partition, id, scene, origin, events);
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
    if scene.entities.len() > MAX_ENTITIES {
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

fn forced_result(result: std::result::Result<Outcome, IoError>) -> Result<Outcome> {
    match result {
        Ok(scene) => Ok(scene),
        Err(IoError::Busy) => Err(Error::new("streaming.cell.busy", "retry the pinned cell")),
        Err(error) => Ok(Err(error.to_string())),
    }
}

/// Reads and applies one cell right now, outside the per-tick budget.
pub(in crate::world::streaming) fn force_load(
    world: &mut World,
    partition: &mut Partition,
    id: CellId,
) -> Result<Vec<EngineEvent>> {
    let mut events = Vec::new();
    let state = partition.streamer.state(id);
    match state {
        Some(CellState::Loaded) => return Ok(events),
        Some(CellState::Unloaded | CellState::Loading) => {}
        _ => {
            return Err(Error::new(
                "streaming.cell.state",
                "the cell is not in a loadable state",
            ));
        }
    }
    let root = world.resource::<ProjectResource>().0.root.clone();
    let file = partition.cells[&id].file.clone();
    let scene = forced_result(blocking_read(root, file))?;
    // On overload preserve the old generation and retry counters unchanged.
    if state == Some(CellState::Unloaded) {
        partition
            .streamer
            .force_begin_load(id)
            .map_err(|e| Error::new("streaming.cell.state", e.0))?;
    } else {
        partition.running.remove(&id);
    }
    let origin = origin_of(world);
    let result = complete(world, partition, id, scene, origin, &mut events);
    match result {
        Ok(()) => {
            remove_proxy(world, partition, id);
            Ok(events)
        }
        Err(message) => {
            emit(world, events);
            Err(Error::new("streaming.cell.load", message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::streaming::partition::workers::View;
    use engine_streaming::{CellKey, Grid, GridPlane, Limits, Source};

    #[test]
    fn saturation_keeps_synchronous_and_forced_cells_retryable() {
        for _ in 0..16 {
            assert!(matches!(sync_job(Err(IoError::Busy)), Job::Pending));
            let error = forced_result(Err(IoError::Busy)).unwrap_err();
            assert_eq!(error.diagnostics[0].code, "streaming.cell.busy");
        }
        let mut job = sync_job(Ok(Err("file missing".into())));
        assert_eq!(job.take().unwrap().err().as_deref(), Some("file missing"));
    }

    fn camera_plan(slots: usize) -> (Streamer, Vec<CellId>, CellId, CellId) {
        let grid = Grid::new(64.0, GridPlane::Xz).unwrap();
        let limits = Limits {
            max_in_flight: slots,
            ..Limits::default()
        };
        let mut streamer = Streamer::new(grid, limits);
        let behind = CellId::default();
        let visible = CellId {
            key: CellKey([0, 0, -2]),
            ..behind
        };
        streamer.add_cell(behind, 1).unwrap();
        streamer.add_cell(visible, 1).unwrap();
        let source = Source {
            position: [0.0; 3],
            priority: 0,
            load_radius: 100.0,
            unload_radius: 200.0,
        };
        let camera = View::looking_down_z();
        let plan = streamer.plan_indexed_with_view(&[source], |id| camera.reaches(&grid, id));
        (streamer, plan.start_loads, behind, visible)
    }

    #[test]
    fn visible_cell_wins_the_only_slot_over_a_nearer_cell_behind_the_camera() {
        let (_, loads, _, visible) = camera_plan(1);
        assert_eq!(loads, [visible]);
    }

    #[test]
    fn pending_cell_behind_camera_does_not_block_a_ready_visible_cell() {
        let (streamer, loads, behind, visible) = camera_plan(2);
        assert_eq!(loads, [visible, behind]);
        let scene = Scene {
            schema: 1,
            baked_lights: None,
            id: "finished".into(),
            entities: Vec::new(),
            source: PathBuf::new(),
        };
        let ready = Job::inline(Ok(scene));
        let mut jobs = BTreeMap::from([(behind, Job::default()), (visible, ready)]);
        let mut applied = Vec::new();
        for id in application_order(&streamer, &jobs) {
            if take_next(&mut jobs, id).is_none() {
                break;
            }
            applied.push(id);
        }
        assert_eq!(applied, [visible]);
        assert!(jobs.contains_key(&behind));
    }
}
