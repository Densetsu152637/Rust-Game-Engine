//! Native editing and query API.
use super::state::{Terrains, ensure_loaded};
use super::{TerrainStatus, invalid};
use crate::Result;
use crate::world::terrain::assets::mapped;
use crate::world::terrain::navigation;
use bevy_ecs::prelude::*;
use engine_terrain::{Brush, EditReport, Heightfield, SampleRect, SculptOp};
use glam::{Mat4, Vec3};
use std::sync::Arc;

#[allow(clippy::expect_used)] // Invariant: `ensure_loaded` inserted the state.
fn edit<R>(
    world: &mut World,
    entity: Entity,
    apply: impl FnOnce(&mut Heightfield) -> engine_terrain::Result<R>,
    region: impl FnOnce(&R) -> Option<Option<SampleRect>>,
) -> Result<R> {
    ensure_loaded(world, entity)?;
    let mut terrains = world.resource_mut::<Terrains>();
    let state = terrains.states.get_mut(&entity).expect("loaded");
    let result = apply(Arc::make_mut(&mut state.field)).map_err(mapped)?;
    // `Some(None)`: nothing changed; `None`: unknown extent, rebuild everything.
    let (columns, rows) = (state.field.columns(), state.field.rows());
    let rect = match region(&result) {
        Some(None) => return Ok(result),
        // Normals read one sample beyond a node, so widen the region by one.
        Some(Some(rect)) => SampleRect::new(
            [rect.min[0].saturating_sub(1), rect.min[1].saturating_sub(1)],
            [(rect.max[0] + 1).min(columns), (rect.max[1] + 1).min(rows)],
        ),
        None => SampleRect::new([0, 0], [columns, rows]),
    };
    state.pending_collision = Some(state.pending_collision.map_or(rect, |p| p.union(rect)));
    if let Some(cpu) = state.cpu.as_mut() {
        cpu.pending = Some(cpu.pending.map_or(rect, |p| p.union(rect)));
    }
    Ok(result)
}

fn samples_of_cells(rect: SampleRect) -> SampleRect {
    SampleRect::new(rect.min, [rect.max[0] + 1, rect.max[1] + 1])
}

/// Applies a sculpt brush (centre in terrain-local coordinates, see [`world_to_local`]).
/// Render chunks and collider tiles touching the returned region rebuild at the next tick.
/// Runtime edits change the live heightfield only; [`export_asset`] serializes it.
///
/// # Errors
///
/// `terrain.component.missing` without an `engine.Terrain`, the component's validation errors,
/// `terrain.capacity` for too many terrains, `runtime.project.unavailable` without a project,
/// and the errors of loading the terrain asset; and the errors of the sculpt operation.
pub fn sculpt(
    world: &mut World,
    entity: Entity,
    brush: &Brush,
    op: SculptOp,
) -> Result<EditReport> {
    edit(
        world,
        entity,
        |f| engine_terrain::sculpt(f, brush, op),
        |r: &EditReport| Some(r.region),
    )
}
/// Paints the splat layer named `layer`.
///
/// # Errors
///
/// `terrain.component.missing` without an `engine.Terrain`, the component's validation errors,
/// `terrain.capacity` for too many terrains, `runtime.project.unavailable` without a project,
/// and the errors of loading the terrain asset; `terrain.layer.unknown` for an unknown layer
/// name; and the errors of the paint operation.
pub fn paint_layer(
    world: &mut World,
    entity: Entity,
    brush: &Brush,
    layer: &str,
) -> Result<EditReport> {
    edit(
        world,
        entity,
        |f| {
            let index = f.layer_index(layer).ok_or_else(|| {
                engine_terrain::Error::new("terrain.layer.unknown", format!("no layer {layer}"))
            })?;
            engine_terrain::paint_layer(f, brush, index)
        },
        |r: &EditReport| Some(r.region),
    )
}
/// Marks (`hole = true`) or clears hole cells; the report's region is in cells.
///
/// # Errors
///
/// `terrain.component.missing` without an `engine.Terrain`, the component's validation errors,
/// `terrain.capacity` for too many terrains, `runtime.project.unavailable` without a project,
/// and the errors of loading the terrain asset; and the errors of the paint operation.
pub fn paint_holes(
    world: &mut World,
    entity: Entity,
    brush: &Brush,
    hole: bool,
) -> Result<EditReport> {
    edit(
        world,
        entity,
        |f| engine_terrain::paint_holes(f, brush, hole),
        |r: &EditReport| Some(r.region.map(samples_of_cells)),
    )
}
/// Runs `change` on the live heightfield; everything rebuilds at the next tick.
///
/// # Errors
///
/// `terrain.component.missing` without an `engine.Terrain`, the component's validation errors,
/// `terrain.capacity` for too many terrains, `runtime.project.unavailable` without a project,
/// and the errors of loading the terrain asset.
pub fn with_heightfield<R>(
    world: &mut World,
    entity: Entity,
    change: impl FnOnce(&mut Heightfield) -> R,
) -> Result<R> {
    edit(world, entity, |f| Ok(change(f)), |_| None)
}
/// The live heightfield (loading the asset first if needed).
///
/// # Errors
///
/// `terrain.component.missing` without an `engine.Terrain`, the component's validation errors,
/// `terrain.capacity` for too many terrains, `runtime.project.unavailable` without a project,
/// and the errors of loading the terrain asset.
pub fn heightfield(world: &mut World, entity: Entity) -> Result<Arc<Heightfield>> {
    ensure_loaded(world, entity)?;
    Ok(world.resource::<Terrains>().states[&entity].field.clone())
}
/// Terrain-local coordinates of a world-space point.
///
/// # Errors
///
/// `scene.transform.invalid` when the entity's world transform does not resolve, and
/// `terrain.transform` when it is singular.
pub fn world_to_local(world: &World, entity: Entity, point: [f32; 3]) -> Result<[f32; 3]> {
    let matrix = Mat4::from_cols_array_2d(&crate::world_transform(world, entity)?.matrix);
    if matrix.determinant().abs() < 1e-12 {
        return Err(invalid("terrain.transform", "Singular terrain transform"));
    }
    Ok(matrix.inverse().transform_point3(point.into()).to_array())
}
/// World-space surface point under world `(x, z)`, or `None` outside the terrain or over a
/// hole. Assumes an upright terrain.
///
/// # Errors
///
/// The errors of [`heightfield`] and of [`world_to_local`].
pub fn height_at_world(world: &mut World, entity: Entity, x: f32, z: f32) -> Result<Option<f32>> {
    let field = heightfield(world, entity)?;
    let local = world_to_local(world, entity, [x, 0.0, z])?;
    if !field.contains(local[0], local[2]) || field.is_hole_at(local[0], local[2]) {
        return Ok(None);
    }
    let h = field.height_at(local[0], local[2]);
    let matrix = Mat4::from_cols_array_2d(&crate::world_transform(world, entity)?.matrix);
    Ok(Some(
        matrix.transform_point3(Vec3::new(local[0], h, local[2])).y,
    ))
}
/// The live heightfield as `.terrain` file bytes (write them to the asset to keep edits).
///
/// # Errors
///
/// The errors of [`heightfield`].
pub fn export_asset(world: &mut World, entity: Entity) -> Result<Vec<u8>> {
    Ok(engine_terrain::asset::encode(&*heightfield(world, entity)?))
}
/// Navigation bake input of the terrain in absolute space (`WorldOrigin.offset` plus the local
/// position; `region` is absolute too). The terrain transform must be a pure translation
/// (navigation meshes are axis-aligned).
///
/// # Errors
///
/// The errors of [`heightfield`]; `scene.transform.invalid` for an unresolvable transform;
/// `terrain.navigation.transform` when it is not a pure translation; `terrain.navigation.empty`
/// without a walkable cell; and the errors of building the triangle soup.
pub fn navigation_input(
    world: &mut World,
    entity: Entity,
    settings: crate::simulation::BakeSettings,
    region: Option<[[f32; 2]; 2]>,
) -> Result<crate::simulation::BakeInput> {
    let field = heightfield(world, entity)?;
    let matrix = Mat4::from_cols_array_2d(&crate::world_transform(world, entity)?.matrix);
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    if !scale.abs_diff_eq(Vec3::ONE, 1e-4) || !rotation.abs_diff_eq(glam::Quat::IDENTITY, 1e-4) {
        return Err(invalid(
            "terrain.navigation.transform",
            "terrain navigation input needs a translation-only terrain transform",
        ));
    }
    // Navigation meshes are absolute: the terrain's local-frame translation plus the offset the
    // local frame is expressed in.
    let offset = crate::world::coordinates::origin(world);
    let origin: [f32; 3] = std::array::from_fn(|i| (f64::from(translation[i]) + offset[i]) as f32);
    let options = engine_terrain::NavInputOptions {
        origin,
        region,
        ..engine_terrain::NavInputOptions::default()
    };
    navigation::navigation_input(&field, &options, settings, Vec::new())
}
/// Counts for telemetry and tests; `None` before the entity's first sync.
pub fn status(world: &World, entity: Entity) -> Option<TerrainStatus> {
    let state = world.get_resource::<Terrains>()?.states.get(&entity)?;
    let mut notes: Vec<String> = Vec::new();
    notes.extend(state.surface_note.clone());
    notes.extend(state.render_note.clone());
    let cpu = state.cpu.as_ref();
    Some(TerrainStatus {
        samples: [state.field.columns(), state.field.rows()],
        revision: state.field.revision(),
        levels: cpu.map_or(0, |c| c.layout.levels()),
        render_path: state.render_path,
        nodes: cpu.map_or(0, |c| c.nodes),
        level_histogram: cpu.map_or_else(Vec::new, |c| c.histogram.clone()),
        budget_limited: cpu.is_some_and(|c| c.budget_limited),
        chunk_entities: state.chunks.len(),
        vertices: state.chunks.values().map(|c| c.vertices).sum(),
        triangles: state.chunks.values().map(|c| c.triangles).sum(),
        colliders: state.colliders.len(),
        holed_colliders: state.colliders.values().filter(|(_, holed)| *holed).count(),
        surface: state.surface.as_ref().map(|(n, ..)| n.clone()),
        notes,
    })
}
