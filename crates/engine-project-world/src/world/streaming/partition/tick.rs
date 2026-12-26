//! The per-tick system: reconcile, plan and step every partition, then publish status and
//! events.
use super::load::{apply_ready, begin_load, unload};
use super::proxy::{HLOD_SPAWNS_PER_TICK, reserve_proxies, sync_proxies};
use super::reconcile::reconcile;
use super::workers::{View, dispatch, views};
use super::{Partition, StreamingRuntime, limits, origin_of};
use crate::runtime::RuntimeLog;
use crate::world::streaming::ParallelStreaming;
use crate::world::streaming::component::{StreamingSource, WorldPartition};
use crate::world::streaming::status::{PartitionStatus, StreamingStatus, clip};
use crate::{EngineEvent, Transform};
use bevy_ecs::prelude::*;
use engine_streaming::{Layer, Source};
use std::collections::BTreeMap;

/// `pre_simulation`: reconcile, then step every partition.
pub(in crate::world::streaming) fn run(world: &mut World) {
    let mut events = Vec::new();
    world.resource_scope(|world, mut rt: Mut<StreamingRuntime>| {
        reconcile(world, &mut rt);
        let ids: Vec<String> = rt.partitions.keys().cloned().collect();
        let cameras = (world.contains_resource::<ParallelStreaming>() && !ids.is_empty())
            .then(|| views(world));
        for id in ids {
            let Some(partition) = rt.partitions.get_mut(&id) else {
                continue;
            };
            let Some(component) = world.get::<WorldPartition>(partition.entity).cloned() else {
                continue;
            };
            if let Err(error) = component.check() {
                let message = error.to_string();
                if partition.diagnostics.back() != Some(&clip(message.clone())) {
                    partition.note(world, message);
                }
                continue;
            }
            step(
                world,
                partition,
                &component,
                cameras.as_deref(),
                &mut events,
            );
        }
        dispatch(world, &mut rt, cameras.as_deref().unwrap_or_default());
        publish_status(world, &rt);
    });
    emit(world, events);
}

fn publish_status(world: &mut World, rt: &StreamingRuntime) {
    let mut map: BTreeMap<String, PartitionStatus> = rt
        .partitions
        .iter()
        .map(|(id, p)| (id.clone(), p.status()))
        .collect();
    for (id, message) in &rt.errors {
        let (_, manifest) = &rt.broken[id];
        map.insert(
            id.clone(),
            PartitionStatus {
                manifest: manifest.clone(),
                diagnostics: vec![message.clone()],
                ..PartitionStatus::default()
            },
        );
    }
    world.insert_resource(StreamingStatus(map));
}

pub(in crate::world::streaming) fn emit(world: &mut World, events: Vec<EngineEvent>) {
    if events.is_empty() {
        return;
    }
    if let Err(error) = crate::emit_events(world, events) {
        world
            .resource_mut::<RuntimeLog>()
            .0
            .push(format!("streaming: events dropped: {error}"));
    }
}

fn step(
    world: &mut World,
    partition: &mut Partition,
    component: &WorldPartition,
    cameras: Option<&[View]>,
    events: &mut Vec<EngineEvent>,
) {
    partition.stats.started = 0;
    partition.stats.applied = 0;
    partition.stats.bytes = 0;
    let origin = origin_of(world);
    sync_config(partition, component);
    partition.proxy_views.clear();
    let views = (component.hlod && partition.has_levels).then_some(&mut partition.proxy_views);
    let sources = collect_sources(world, component, origin, views);
    partition.sources = sources.len();

    let plan = if let Some(cameras) = cameras {
        let grid = *partition.streamer.grid();
        partition.streamer.plan_indexed_with_view(&sources, |id| {
            cameras.is_empty() || cameras.iter().any(|camera| camera.reaches(&grid, id))
        })
    } else {
        partition.streamer.plan(&sources)
    };
    for id in &plan.cancel_loads {
        partition.running.remove(id);
    }
    let mut budget = HLOD_SPAWNS_PER_TICK;
    if !plan.start_unloads.is_empty() && component.hlod {
        budget = reserve_proxies(world, partition, component, &sources, origin);
    }
    for id in &plan.start_unloads {
        unload(world, partition, *id, events);
    }
    for id in &plan.start_loads {
        begin_load(world, partition, *id, component.synchronous);
    }
    partition.stats.started = plan.start_loads.len();
    apply_ready(world, partition, component, origin, events);
    sync_proxies(world, partition, component, &sources, origin, budget);
}

fn sync_config(partition: &mut Partition, component: &WorldPartition) {
    partition.streamer.set_limits(limits(component));
    for layer in &component.layers {
        let _ = partition.streamer.layer(&layer.name);
    }
    let layers: Vec<(Layer, String)> = partition
        .streamer
        .layers()
        .map(|(layer, name, _)| (layer, name.to_owned()))
        .collect();
    for (layer, name) in layers {
        partition
            .streamer
            .set_layer_enabled(layer, component.layer_enabled(&name));
    }
}

fn absolute_position(world: &World, entity: Entity, origin: [f64; 3]) -> Option<[f64; 3]> {
    let local = crate::transforms::world_transform(world, entity)
        .map(|t| t.position())
        .ok()
        .or_else(|| world.get::<Transform>(entity).map(|t| t.position))?;
    Some(std::array::from_fn(|i| origin[i] + f64::from(local[i])))
}

fn collect_sources(
    world: &mut World,
    component: &WorldPartition,
    origin: [f64; 3],
    mut views: Option<&mut Vec<engine_streaming::ProxyView>>,
) -> Vec<Source> {
    use crate::rendering3d::Projection3D;
    use engine_streaming::ProxyView;

    let mut sources = Vec::new();
    let mut query = world.query::<(Entity, &StreamingSource)>();
    let mut found: Vec<(Entity, StreamingSource)> =
        query.iter(world).map(|(e, s)| (e, s.clone())).collect();
    found.sort_by_key(|(entity, _)| entity.to_bits());
    for (entity, source) in found {
        if !source.enabled || source.check().is_err() {
            continue;
        }
        if let Some(position) = absolute_position(world, entity, origin) {
            if let Some(output) = &mut views {
                output.push(ProxyView::perspective(
                    position,
                    std::f64::consts::FRAC_PI_3,
                ));
            }
            sources.push(Source {
                position,
                priority: source.priority,
                load_radius: component.load_radius * source.radius_scale,
                unload_radius: component.unload_radius * source.radius_scale,
            });
        }
    }
    if component.camera_source {
        let mut query = world.query::<(Entity, &crate::rendering3d::Camera3D)>();
        let mut cameras: Vec<_> = query
            .iter(world)
            .filter(|(_, camera)| camera.active)
            .collect();
        cameras.sort_by_key(|(entity, _)| entity.to_bits());
        for (entity, camera) in cameras {
            if let Some(position) = absolute_position(world, entity, origin) {
                if let Some(output) = &mut views {
                    output.push(match &camera.projection {
                        Projection3D::Perspective { fov_y_radians, .. } => {
                            ProxyView::perspective(position, f64::from(*fov_y_radians))
                        }
                        Projection3D::Orthographic { height, .. } => {
                            ProxyView::orthographic(f64::from(*height))
                        }
                    });
                }
                sources.push(Source {
                    position,
                    priority: 0,
                    load_radius: component.load_radius,
                    unload_radius: component.unload_radius,
                });
            }
        }
    }
    sources
}

/// Runs `f` with the runtime resource taken out of the world, after reconciling partitions.
pub(in crate::world::streaming) fn with_runtime<R>(
    world: &mut World,
    f: impl FnOnce(&mut World, &mut StreamingRuntime) -> R,
) -> R {
    world.resource_scope(|world, mut rt: Mut<StreamingRuntime>| {
        reconcile(world, &mut rt);
        let result = f(world, &mut rt);
        publish_status(world, &rt);
        result
    })
}
