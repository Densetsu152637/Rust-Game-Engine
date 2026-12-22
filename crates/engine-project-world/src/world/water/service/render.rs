//! Render paths: CPU surface mesh entities, the GPU render set and the underwater view.
use super::super::component::{WaterRenderMode, WaveModel};
use super::mesh::{shore_grid, surface_mesh};
use super::query::water_at;
use super::{
    Body, Ground, UnderwaterView, WaterClock, WaterGpuRenderer, WaterMesh, WaterRenderItem,
    WaterRenderSet, Waters, authored_id,
};
use crate::rendering3d::{Camera3D, MeshMaterial};
use crate::runtime::AuthoredId;
use crate::{GeometryOverride, MeshRenderer, Parent, Result, Transform};
use bevy_ecs::prelude::*;
use glam::Vec3;
use std::sync::Arc;

fn active_camera_position(world: &World) -> Option<Vec3> {
    let mut cameras: Vec<(String, Entity)> = crate::walk::with::<Camera3D>(world)
        .filter(|e| e.get::<Camera3D>().is_some_and(|c| c.active))
        .map(|e| (authored_id(world, e.id()), e.id()))
        .collect();
    cameras.sort();
    let (_, camera) = cameras.into_iter().next()?;
    crate::world_transform(world, camera)
        .ok()
        .map(|t| Vec3::from(t.position()))
}

/// Chooses each body's render path, rebuilds CPU surface meshes, publishes GPU-path bodies in
/// [`WaterRenderSet`] and updates [`UnderwaterView`] for the active camera. Runs from
/// `world::post_transforms`.
///
/// # Errors
///
/// Never fails.
///
/// # Panics
///
/// When [`Waters`](super::Waters) is present without the [`WaterClock`](super::WaterClock) that
/// [`install`](crate::world::water::install) inserts.
pub fn update_water_render(world: &mut World) -> Result<()> {
    if !world.contains_resource::<Waters>() {
        return Ok(());
    }
    let gpu_installed = world.contains_resource::<WaterGpuRenderer>();
    let clock = *world.resource::<WaterClock>();
    let mut set = WaterRenderSet {
        items: Vec::new(),
        time: clock.time as f32,
    };
    let owners: Vec<Entity> = world.resource::<Waters>().bodies.keys().copied().collect();
    let ground = world.resource::<Waters>().ground.clone();
    for entity in owners {
        let Some(mut body) = world.resource_mut::<Waters>().bodies.remove(&entity) else {
            continue;
        };
        set.items
            .extend(draw_body(world, &ground, entity, &mut body, gpu_installed));
        world.resource_mut::<Waters>().bodies.insert(entity, body);
    }
    world.insert_resource(set);
    let view = match active_camera_position(world) {
        Some(camera) => match water_at(world, camera) {
            Some(q) => UnderwaterView {
                underwater: q.underwater,
                water: q.underwater.map(|_| q.id),
            },
            None => UnderwaterView::default(),
        },
        None => UnderwaterView::default(),
    };
    world.insert_resource(view);
    Ok(())
}

/// Puts one body on its render path for this tick; the item to publish when the GPU feature
/// draws it.
fn draw_body(
    world: &mut World,
    ground: &Ground,
    entity: Entity,
    body: &mut Body,
    gpu_installed: bool,
) -> Option<WaterRenderItem> {
    let gpu = match body.component.render_mode {
        WaterRenderMode::Cpu => false,
        WaterRenderMode::Gpu => true,
        WaterRenderMode::Auto => gpu_installed,
    };
    note_body(body, gpu_installed);
    let shore = shore_grid(ground, body);
    let visible = body.component.visible;
    if !visible || gpu {
        if let Some(mesh) = body.mesh.take() {
            world.despawn(mesh);
        }
        body.mesh_counts = (0, 0);
        body.render_path = if visible { "gpu-feature" } else { "hidden" };
        return visible.then(|| render_item(entity, body, shore));
    }
    update_cpu_mesh(world, entity, body, shore.as_deref().map(|v| v.as_slice()));
    None
}

/// Replaces the body's notes with those of its authored render and wave settings.
fn note_body(body: &mut Body, gpu_installed: bool) {
    body.notes.clear();
    if body.component.render_mode == WaterRenderMode::Gpu && !gpu_installed {
        body.notes.push(
            "render_mode gpu but no water GPU renderer is installed \
             (engine_world_render::install); nothing draws"
                .into(),
        );
    }
    if body.component.waves.model == WaveModel::Gerstner && body.gerstner.is_none() {
        body.notes
            .push("wave model gerstner without waves: the surface is flat".into());
    }
    if let Some(g) = &body.gerstner
        && g.steepness_scale() < 1.0
    {
        body.notes.push(format!(
            "Gerstner steepness sum scaled by {:.3} to keep the surface loop-free",
            g.steepness_scale()
        ));
    }
}

/// The GPU feature's view of `body`.
fn render_item(owner: Entity, body: &Body, shore: Option<Arc<Vec<[f32; 2]>>>) -> WaterRenderItem {
    WaterRenderItem {
        owner,
        id: body.id.clone(),
        kind: body.component.kind,
        surface: body.surface.clone(),
        world_from_local: body.world_from_local.to_cols_array_2d(),
        half_extent: body.component.half_extent,
        grid_resolution: body.component.grid_resolution,
        cast_shadows: body.component.cast_shadows,
        shore,
        revision: body.revision,
    }
}

/// Spawns or refreshes the body's CPU surface mesh entity.
fn update_cpu_mesh(world: &mut World, entity: Entity, body: &mut Body, shore: Option<&[[f32; 2]]>) {
    body.render_path = "cpu-mesh";
    if body.component.cast_shadows {
        body.notes.push(
            "cast_shadows requires the GPU water renderer; transparent CPU surface meshes cannot write the engine shadow atlas"
                .into(),
        );
    }
    let mesh = surface_mesh(body, shore);
    body.mesh_counts = (mesh.vertices.len(), mesh.indices.len() / 3);
    let geometry = GeometryOverride(Arc::new(mesh));
    let optics = &body.component.optics;
    let material = MeshMaterial {
        tint: [1.0, 1.0, 1.0, 0.75],
        transparent: true,
        roughness: optics.roughness,
        metallic: 0.0,
        cast_shadows: false,
        ..MeshMaterial::default()
    };
    // The mesh is parented by authored id: a body without a registered one (it would
    // fall back to `entity:<bits>`) cannot own a mesh without a dangling `Parent`.
    let registered = world
        .get::<AuthoredId>(entity)
        .is_some_and(|a| crate::services::find_entity(world, &a.id) == Some(entity));
    match body.mesh.filter(|m| world.get_entity(*m).is_ok()) {
        _ if !registered => {
            if let Some(mesh) = body.mesh.take() {
                world.despawn(mesh);
            }
            body.mesh_counts = (0, 0);
            body.render_path = "hidden";
            body.notes.push(
                "the CPU surface mesh needs an authored ID registered in the entity \
                 lookup; nothing draws"
                    .into(),
            );
        }
        Some(mesh) => {
            world.entity_mut(mesh).insert((geometry, material));
        }
        None => {
            let name = format!("water:{}/surface", body.id);
            let spawned = world
                .spawn((
                    AuthoredId {
                        id: name.clone(),
                        name,
                    },
                    Transform::default(),
                    Parent(body.id.clone()),
                    MeshRenderer {
                        version: 1,
                        mesh: String::new(),
                        texture: None,
                    },
                    geometry,
                    material,
                    WaterMesh { owner: entity },
                ))
                .id();
            body.mesh = Some(spawned);
        }
    }
}
