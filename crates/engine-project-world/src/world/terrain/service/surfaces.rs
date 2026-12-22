//! The PCG surface a terrain registers, and the regeneration of the volumes standing on it.
use super::invalid;
use super::state::State;
use crate::Result;
use crate::world::pcg::{PcgSurfaceRegistry, PcgVolume};
use crate::world::terrain::component::TerrainComponent;
use crate::world::terrain::surface::TerrainSurface;
use bevy_ecs::prelude::*;
use glam::Mat4;
use std::collections::BTreeSet;
use std::sync::Arc;

pub(super) fn sync_surface(
    world: &mut World,
    entity: Entity,
    component: &TerrainComponent,
    state: &mut State,
    claimed: &mut BTreeSet<String>,
) -> Result<()> {
    let name = component.surface.clone();
    state.surface_note = None;
    let previous = state.surface.as_ref().map(|(n, ..)| n.clone());
    if name.is_empty() || claimed.contains(&name) {
        if !name.is_empty() {
            state.surface_note = Some(format!(
                "surface name {name} is already registered by another terrain"
            ));
        }
        if let Some(old) = previous {
            world.resource_mut::<PcgSurfaceRegistry>().remove(&old);
        }
        state.surface = None;
        return Ok(());
    }
    claimed.insert(name.clone());
    let matrix = crate::world_transform(world, entity)?.matrix;
    let revision = state.field.revision();
    let origin = crate::world::coordinates::origin(world);
    if state
        .surface
        .as_ref()
        .is_some_and(|(n, r, m, _)| *n == name && *r == revision && *m == matrix)
        && world
            .get_resource::<PcgSurfaceRegistry>()
            .is_some_and(|r| r.get(&name).is_some())
    {
        return Ok(());
    }
    // A pure origin translation moves the terrain matrix by exactly the origin delta: the
    // ground is unchanged in absolute terms and PCG hashes absolute coordinates, so the volumes
    // standing on it need no regeneration.
    let translated_only = state.surface.as_ref().is_some_and(|(n, r, m, o)| {
        *n == name && *r == revision && is_origin_translation(m, &matrix, o, &origin)
    });
    let surface = TerrainSurface::new(state.field.clone(), Mat4::from_cols_array_2d(&matrix))
        .ok_or_else(|| invalid("terrain.transform", "Singular terrain transform"))?;
    if !world.contains_resource::<PcgSurfaceRegistry>() {
        world.init_resource::<PcgSurfaceRegistry>();
    }
    let mut registry = world.resource_mut::<PcgSurfaceRegistry>();
    if let Some(old) = previous.filter(|old| *old != name) {
        registry.remove(&old);
    }
    registry.insert(name.clone(), Arc::new(surface));
    // Surface contents are not tracked by PCG: regenerate the volumes standing on this one.
    if !translated_only {
        let mut volumes = world.query::<&mut PcgVolume>();
        for mut volume in volumes.iter_mut(world) {
            if volume.surface == name {
                volume.regenerate = volume.regenerate.wrapping_add(1);
            }
        }
    }
    state.surface = Some((name, revision, matrix, origin));
    Ok(())
}

/// Whether `new` is `old` moved by exactly the origin shift `old_origin -> new_origin` (same
/// linear part; translation changed by `old_origin - new_origin`).
fn is_origin_translation(
    old: &[[f32; 4]; 4],
    new: &[[f32; 4]; 4],
    old_origin: &[f64; 3],
    new_origin: &[f64; 3],
) -> bool {
    if old_origin == new_origin {
        return false;
    }
    let linear = (0..3).all(|c| (0..4).all(|r| old[c][r] == new[c][r]));
    linear
        && (0..3).all(|axis| {
            let expected = f64::from(old[3][axis]) + old_origin[axis] - new_origin[axis];
            let tolerance = 1e-5 * expected.abs().max(1.0) + 1e-3;
            (f64::from(new[3][axis]) - expected).abs() <= tolerance
        })
}
