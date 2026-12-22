//! Instance generation and loading, re-projection onto the ground and origin frames.
use super::invalid;
use super::state::State;
use crate::Result;
use crate::runtime::ProjectResource;
use crate::world::foliage::assets::{load_foliage, mapped, resolve_density_maps};
use crate::world::foliage::component::FoliageComponent;
use crate::world::foliage::ground;
use bevy_ecs::prelude::*;
use engine_foliage::{FoliageField, ScatterParams, scatter, validate_types};
use engine_pcg::Aabb;
use std::sync::Arc;

pub(super) fn bounds_of(
    world: &World,
    entity: Entity,
    component: &FoliageComponent,
) -> Result<Aabb> {
    let position = crate::world_transform(world, entity)?.position();
    let half = component.size.map(|v| v * 0.5);
    let centre: [f32; 3] = std::array::from_fn(|i| position[i] + component.center[i]);
    Ok(Aabb::new(
        std::array::from_fn(|i| centre[i] - half[i]),
        std::array::from_fn(|i| centre[i] + half[i]),
    ))
}

// ---- generation ----------------------------------------------------------------------------

pub(super) fn generate(
    world: &mut World,
    entity: Entity,
    component: &FoliageComponent,
    ground: Result<ground::Ground>,
    state: &mut State,
) -> Result<()> {
    let ground = ground?;
    let project = world
        .get_resource::<ProjectResource>()
        .ok_or_else(|| invalid("runtime.project.unavailable", "No project resource"))?
        .0
        .clone();
    let mut resolved = component.types.clone();
    resolve_density_maps(&project, &mut resolved)?;
    let bounds = bounds_of(world, entity, component)?;
    let origin = crate::world::coordinates::origin(world);
    let params = ScatterParams {
        seed: component.seed,
        bounds,
        cell_size: component.cell_size,
        zones: &component.exclusion_zones,
        holes: ground.holes(),
        max_instances: component.max_instances as usize,
        // Candidate cells hash in absolute coordinates: the same forest at any origin offset.
        origin: [origin[0], origin[2]],
    };
    let result = scatter(&resolved, &*ground.surface, &params).map_err(mapped)?;
    state.types = component.types.clone();
    state.field = Arc::new(result.field);
    state.scatter = result.types;
    state.frame = origin;
    Ok(())
}

pub(super) fn load_asset_mode(
    world: &World,
    component: &FoliageComponent,
    state: &mut State,
) -> Result<()> {
    let project = world
        .get_resource::<ProjectResource>()
        .ok_or_else(|| invalid("runtime.project.unavailable", "No project resource"))?
        .0
        .clone();
    let asset = load_foliage(&project, &component.instances)?;
    let mut types = asset.types;
    let mut notes = Vec::new();
    for over in &component.types {
        match types.iter_mut().find(|t| t.name == over.name) {
            Some(slot) => *slot = over.clone(),
            None => notes.push(format!(
                "type override `{}` matches no type of the asset",
                over.name
            )),
        }
    }
    validate_types(&types).map_err(mapped)?;
    state.types = types;
    state.field = Arc::new(asset.field);
    state.frame = [0.0; 3];
    state.scatter.clear();
    state.notes.retain(|n| !n.starts_with("type override"));
    state.notes.extend(notes);
    Ok(())
}

/// Puts every instance back on the ground: height from the surface, instances over terrain
/// holes removed. Returns `(moved or removed instances)`.
pub(super) fn reproject(state: &mut State, ground: &ground::Ground) -> usize {
    let types = state.types.clone();
    let bounds = ground.surface.bounds();
    let field = Arc::make_mut(&mut state.field);
    let (_, removed) = field.map_instances(|i| {
        let (x, z) = (i.position[0], i.position[2]);
        if x < bounds.min.x || x > bounds.max.x || z < bounds.min.z || z > bounds.max.z {
            return true;
        }
        if ground.holes().is_some_and(|h| h.is_hole(x, z)) {
            return false;
        }
        let offset = types
            .get(usize::from(i.type_index))
            .map_or(0.0, |t| t.ground_offset);
        i.position[1] = ground.surface.height(x, z) + offset;
        true
    });
    removed
}

pub(super) fn ground_label(component: &FoliageComponent) -> String {
    if component.terrain.is_empty() {
        format!("surface:{}", component.surface)
    } else {
        format!("terrain:{}", component.terrain)
    }
}

/// Moves the instances into the current `WorldOrigin` frame when it differs from the one they
/// are expressed in (after an origin shift, or for absolute asset positions). The coordinates
/// service already shifted the CPU cluster entities; they are dropped and rebuilt from the
/// moved field so nothing is shifted twice. Returns whether the frame changed.
pub(super) fn reexpress(world: &mut World, state: &mut State) -> Result<bool> {
    let offset = crate::world::coordinates::origin(world);
    if state.frame == offset {
        return Ok(false);
    }
    let delta: [f64; 3] = std::array::from_fn(|i| state.frame[i] - offset[i]);
    if !state.field.is_empty() {
        let mut moved = FoliageField::new(state.field.cell_size()).map_err(mapped)?;
        moved
            .extend(state.field.iter().map(|instance| {
                let mut instance = *instance;
                for (value, delta) in instance.position.iter_mut().zip(delta) {
                    *value = (f64::from(*value) + delta) as f32;
                }
                instance
            }))
            .map_err(mapped)?;
        state.field = Arc::new(moved);
        state.cpu.clear(world);
    }
    state.frame = offset;
    Ok(true)
}
