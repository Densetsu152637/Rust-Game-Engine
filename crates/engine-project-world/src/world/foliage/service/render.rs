//! The post-transforms tick hook: render paths, CPU clusters and the GPU render set.
use super::state::{Foliages, State, log, owner_id};
use super::{
    FoliageGpuRenderer, FoliageRenderItem, FoliageRenderSet, FoliageRenderType, RenderImpostor,
    invalid,
};
use crate::Result;
use crate::rendering3d::Camera3D;
use crate::runtime::{AuthoredId, ProjectResource};
use crate::world::foliage::assets::Loaded;
use crate::world::foliage::component::{FoliageComponent, FoliageRenderMode};
use crate::world::foliage::cpu;
use bevy_ecs::prelude::*;
use engine_foliage::LodBands;
use glam::Vec3;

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

fn ensure_loaded(world: &World, state: &mut State) -> Result<()> {
    if state
        .loaded
        .as_ref()
        .is_some_and(|l| l.types == state.types)
    {
        return Ok(());
    }
    let project = world
        .get_resource::<ProjectResource>()
        .ok_or_else(|| invalid("runtime.project.unavailable", "No project resource"))?
        .0
        .clone();
    state.loaded = Some(Loaded::load(&project, &state.types)?);
    Ok(())
}

fn render_item(
    entity: Entity,
    id: &str,
    component: &FoliageComponent,
    state: &State,
) -> Option<FoliageRenderItem> {
    let loaded = state.loaded.as_ref()?;
    let c = &component.culling;
    let types = state
        .types
        .iter()
        .zip(&loaded.data)
        .map(|(t, data)| FoliageRenderType {
            name: t.name.clone(),
            meshes: data.meshes.clone(),
            texture: data.texture.clone(),
            tint: t.tint,
            impostor: t
                .impostor
                .as_ref()
                .zip(data.impostor.clone())
                .map(|(i, texture)| RenderImpostor {
                    texture,
                    size: i.size,
                }),
            bands: LodBands::for_type(t, c.max_distance, c.lod_scale, c.hysteresis),
            wind_weight: t.wind_weight,
        })
        .collect();
    Some(FoliageRenderItem {
        owner: entity,
        id: id.to_owned(),
        types,
        field: state.field.clone(),
        wind: component.wind,
    })
}

/// Chooses each foliage's render path, builds CPU cluster meshes for the active `Camera3D`
/// and publishes GPU-path foliage in [`FoliageRenderSet`]. Runs from `world::post_transforms`.
///
/// # Errors
///
/// Never fails at present: render asset errors hide that foliage and appear in its status notes.
///
/// # Panics
///
/// When other code despawned a CPU cluster entity that this call rebuilds.
#[allow(clippy::expect_used)] // Invariant: `owners` are keys of `states`, and each state is put back.
pub fn update_foliage_render(world: &mut World) -> Result<()> {
    if !world.contains_resource::<Foliages>() {
        return Ok(());
    }
    let gpu_installed = world.contains_resource::<FoliageGpuRenderer>();
    let camera = active_camera_position(world);
    let owners: Vec<Entity> = world
        .resource::<Foliages>()
        .states
        .keys()
        .copied()
        .collect();
    let mut set = FoliageRenderSet::default();
    for entity in owners {
        let Some(component) = world.get::<FoliageComponent>(entity).cloned() else {
            continue;
        };
        let Ok(id) = owner_id(world, entity) else {
            continue;
        };
        let mut state = world
            .resource_mut::<Foliages>()
            .states
            .remove(&entity)
            .expect("listed above");
        let gpu = match component.render_mode {
            FoliageRenderMode::Cpu => false,
            FoliageRenderMode::Gpu => true,
            FoliageRenderMode::Auto => gpu_installed,
        };
        state.notes.retain(|n| !n.starts_with("render"));
        if component.render_mode == FoliageRenderMode::Gpu && !gpu_installed {
            state.notes.push(
                "render_mode gpu but no foliage GPU renderer is installed \
                 (engine_world_render::install); nothing draws"
                    .to_owned(),
            );
        }
        let loaded = if component.visible && !state.field.is_empty() {
            ensure_loaded(world, &mut state)
        } else {
            Ok(())
        };
        if let Err(error) = loaded {
            let message = format!("render assets: {error}");
            if state.render_error.as_ref() != Some(&message) {
                log(world, &id, &message);
                state.render_error = Some(message.clone());
            }
            state.notes.push(message);
            state.cpu.clear(world);
            state.render_path = "hidden";
        } else if !component.visible {
            state.render_error = None;
            state.cpu.clear(world);
            state.render_path = "hidden";
        } else if gpu {
            state.cpu.clear(world);
            state.render_path = "gpu-feature";
            if let Some(item) = render_item(entity, &id, &component, &state) {
                set.items.push(item);
            }
        } else {
            state.render_path = "cpu-clusters";
            if let Some(loaded) = state.loaded.clone().filter(|_| !state.field.is_empty()) {
                let field = state.field.clone();
                let types = state.types.clone();
                cpu::update(
                    world,
                    &mut state.cpu,
                    &cpu::Inputs {
                        owner: entity,
                        owner_id: &id,
                        field: &field,
                        types: &types,
                        loaded: &loaded,
                        default_cull: component.culling.max_distance,
                        lod_scale: component.culling.lod_scale,
                        hysteresis: component.culling.hysteresis,
                        budget: component.cpu_vertex_budget,
                        camera,
                    },
                );
            } else {
                state.cpu.clear(world);
            }
        }
        world
            .resource_mut::<Foliages>()
            .states
            .insert(entity, state);
    }
    world.insert_resource(set);
    Ok(())
}
