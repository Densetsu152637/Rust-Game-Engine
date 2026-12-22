//! The post-transforms tick hook: the render path of each terrain and the GPU render set.
use super::chunks::sync_chunks;
use super::state::{State, Terrains, component, owner_id, put_state, record_failure, take_state};
use super::{TerrainGpuRenderer, TerrainRenderItem, TerrainRenderSet, invalid};
use crate::Result;
use crate::rendering3d::Camera3D;
use crate::runtime::{AuthoredId, ProjectResource};
use crate::world::terrain::component::TerrainRenderMode;
use bevy_ecs::prelude::*;
use glam::{Mat4, Vec3};
use std::sync::Arc;

fn active_camera_position(world: &mut World) -> Option<Vec3> {
    let mut cameras: Vec<(String, Entity)> = crate::walk::with::<Camera3D>(world)
        .filter(|e| e.get::<Camera3D>().is_some_and(|c| c.active))
        .map(|e| {
            (
                e.get::<AuthoredId>()
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| e.id().to_bits().to_string()),
                e.id(),
            )
        })
        .collect();
    cameras.sort();
    let (_, camera) = cameras.into_iter().next()?;
    crate::world_transform(world, camera)
        .ok()
        .map(|t| Vec3::from(t.position()))
}

fn load_images(world: &World, state: &mut State) -> Result<()> {
    if state.images_loaded {
        return Ok(());
    }
    let project = world
        .get_resource::<ProjectResource>()
        .ok_or_else(|| invalid("runtime.project.unavailable", "No project resource"))?
        .0
        .clone();
    for layer in &mut state.layers {
        layer.image = match &layer.texture {
            Some(id) => {
                project.require_asset(id, "texture")?;
                Some(Arc::new(crate::content::load_texture(
                    &project.resolve_asset(id)?,
                )?))
            }
            None => None,
        };
    }
    state.images_loaded = true;
    Ok(())
}

/// Chooses each terrain's render path, rebuilds CPU fallback chunks for the active
/// `Camera3D` and publishes GPU-path terrains in [`TerrainRenderSet`]. Runs from
/// `world::post_transforms`.
///
/// # Errors
///
/// Never fails at present: a terrain that cannot be drawn is reported by
/// [`failure`](super::failure).
///
/// # Panics
///
/// When other code despawned a CPU chunk entity that this call updates.
pub fn update_terrain_render(world: &mut World) -> Result<()> {
    if !world.contains_resource::<Terrains>() {
        return Ok(());
    }
    let gpu_installed = world.contains_resource::<TerrainGpuRenderer>();
    let camera = active_camera_position(world);
    let owners: Vec<Entity> = world
        .resource::<Terrains>()
        .states
        .keys()
        .copied()
        .collect();
    let mut set = TerrainRenderSet::default();
    for entity in owners {
        let result = render_one(world, entity, gpu_installed, camera, &mut set);
        record_failure(world, entity, true, result);
    }
    world.insert_resource(set);
    Ok(())
}

fn render_one(
    world: &mut World,
    entity: Entity,
    gpu_installed: bool,
    camera: Option<Vec3>,
    set: &mut TerrainRenderSet,
) -> Result<()> {
    let Ok(component) = component(world, entity) else {
        return Ok(());
    };
    let owner = owner_id(world, entity)?;
    let matrix = crate::world_transform(world, entity)?.matrix;
    let mut state = take_state(world, entity);
    let gpu = match component.render_mode {
        TerrainRenderMode::Cpu => false,
        TerrainRenderMode::Gpu => true,
        TerrainRenderMode::Auto => gpu_installed,
    };
    state.render_note =
        (component.render_mode == TerrainRenderMode::Gpu && !gpu_installed).then(|| {
            "render_mode gpu but no terrain GPU renderer is installed \
             (engine_world_render::install); nothing draws"
                .to_owned()
        });
    let result = if !component.visible || gpu {
        for (_, chunk) in std::mem::take(&mut state.chunks) {
            world.despawn(chunk.entity);
        }
        state.cpu = None;
        state.render_path = if component.visible {
            "gpu-feature"
        } else {
            "hidden"
        };
        if component.visible {
            load_images(world, &mut state).map(|_| {
                set.items.push(TerrainRenderItem {
                    owner: entity,
                    id: owner.clone(),
                    field: state.field.clone(),
                    lod: component.lod,
                    layers: state.layers.clone(),
                    world_from_local: matrix,
                });
            })
        } else {
            Ok(())
        }
    } else {
        state.render_path = "cpu-mesh-chunks";
        let viewer = camera.map(|p| {
            Mat4::from_cols_array_2d(&matrix)
                .inverse()
                .transform_point3(p)
        });
        sync_chunks(world, entity, &owner, &component, &mut state, viewer)
    };
    put_state(world, entity, state);
    result
}
