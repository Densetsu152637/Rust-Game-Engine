//! Checks second UV sets, sizes a region for every receiver and packs the regions into maps.
//!
//! The result depends on nothing but the arguments: every list keeps the order of the input or is
//! sorted by a key without ties, and the arithmetic is exact to the bit on every platform (see
//! `geometry`).
mod charts;
mod gap;
pub(crate) mod geometry;
mod mesh;
mod overlap;
mod pack;

use crate::error::{LightmapError, Result, Uv2Problem};
use crate::output::{AtlasPlan, BakeWarning, Region};
use crate::settings::BakeSettings;
use crate::types::{BakeInput, BakeMesh, BakeReceiver};
use charts::BoundaryEdge;
use geometry::{Affine, area_normal, corners, dot, pick};
use pack::Packing;
use std::cmp::Reverse;

/// Most maps in one `indirect` asset.
const MAX_MAPS: usize = 8;
const MAX_RECEIVERS: usize = 4096;
/// Most triangles of all instances together, each instance counted.
const MAX_TRIANGLES: u64 = 4_000_000;
/// Smallest edge of a region in texels.
const MIN_REGION: f64 = 4.0;
/// The range of [`BakeSettings::texels_per_metre`].
const MIN_DENSITY: f32 = 0.01;
const MAX_DENSITY: f32 = 256.0;

/// What `plan` needs of a mesh, however many receivers use it.
struct MeshLayout {
    /// Triangles that have an area in space.
    triangles: Vec<u32>,
    uv_area: f64,
    rims: Vec<BoundaryEdge>,
}

/// An instance that gets a region.
struct Receiver<'a> {
    /// Index into the instances.
    instance: usize,
    /// Index into the meshes.
    mesh: usize,
    entity: &'a str,
    /// Edge of the region at 1 texel per metre, before rounding.
    texels: f64,
}

/// Validates the second UV sets, sizes a region for every receiver and packs them.
/// `texel_budget` bounds the sum of all map texels.
///
/// A region is a square of `ceil(sqrt(world area / UV area) * texels_per_metre * density)`
/// texels per edge, at least 4, and holds the whole 0..=1 range of the second UV set. Regions are
/// at least twice `padding` texels apart. An input without receivers gives an empty plan.
///
/// Triangles belong to one chart if vertices of the same position and UV join them. Charts less
/// than 2 texels apart give a [`BakeWarning::ChartGap`]. That search stops after 2^28 edge
/// comparisons over all receivers. From then on a warning can be missing or overstate the gap.
///
/// # Errors
/// - [`LightmapError::Setting`] if `settings` are not valid.
/// - [`LightmapError::Limit`] for more than 4096 receivers, more than 4,000,000 triangles over
///   all instances, more vertices in a mesh than an index can name, or triangles that together
///   span more than 2^30 rows and columns of texels.
/// - [`LightmapError::Input`] if an instance names no mesh, or if the density, the transform or
///   the mesh of a receiver is inconsistent or not finite.
/// - [`LightmapError::MissingUv2`] with every receiver whose mesh has no second UV set.
/// - [`LightmapError::InvalidUv2`] for a coordinate outside 0..=1, a chart without area, or a
///   texel whose centre is owned by more than two triangles, or by two that do not use two of the
///   same vertex indices. Vertices duplicated along an edge, as for normals, are not the same.
/// - [`LightmapError::AtlasFull`] if the regions need more than 8 maps of `max_edge` texels, or
///   more texels than `texel_budget`. A density 1% above the reported one does not fit either.
pub fn plan(input: &BakeInput, settings: &BakeSettings, texel_budget: u64) -> Result<AtlasPlan> {
    settings.validate()?;
    check_counts(input)?;
    check_uv2_present(input)?;
    let mut layouts: Vec<Option<MeshLayout>> = input.meshes.iter().map(|_| None).collect();
    let mut receivers = Vec::new();
    for (instance, source) in input.instances.iter().enumerate() {
        let Some(receiver) = &source.receiver else {
            continue;
        };
        let mesh = &input.meshes[source.mesh];
        let layout = match &mut layouts[source.mesh] {
            Some(layout) => layout,
            empty => empty.insert(mesh_layout(mesh, &source.entity)?),
        };
        receivers.push(Receiver {
            instance,
            mesh: source.mesh,
            entity: &source.entity,
            texels: texels_at_one_per_metre(
                mesh,
                layout,
                &source.world_from_local,
                receiver,
                &source.entity,
            )?,
        });
    }
    let fit = |density: f32| arrange(&receivers, settings, density, texel_budget);
    let Some((sizes, packing)) = fit(settings.texels_per_metre) else {
        return Err(LightmapError::AtlasFull {
            fitting_density: largest_fitting(settings.texels_per_metre, |density| {
                fit(density).is_some()
            }),
        });
    };
    let warnings = check_texels(input, &receivers, &layouts, &sizes)?;
    let regions = receivers
        .iter()
        .zip(sizes)
        .zip(packing.places)
        .map(|((receiver, size), (lightmap, origin))| Region {
            instance: receiver.instance,
            lightmap,
            origin,
            size,
        })
        .collect();
    Ok(AtlasPlan {
        map_sizes: packing.map_sizes,
        regions,
        warnings,
    })
}

/// Checks the limits and the mesh of every instance, before anything is allocated.
fn check_counts(input: &BakeInput) -> Result<()> {
    let limit = |what, value: u64, max: u64| {
        if value > max {
            return Err(LightmapError::Limit { what, value, max });
        }
        Ok(())
    };
    let receivers = input.instances.iter().filter(|i| i.receiver.is_some());
    limit("receivers", receivers.count() as u64, MAX_RECEIVERS as u64)?;
    let mut triangles = 0_u64;
    for instance in &input.instances {
        let mesh = input.meshes.get(instance.mesh).ok_or_else(|| {
            input_error(
                &instance.entity,
                format!(
                    "mesh {} is not one of the {} meshes",
                    instance.mesh,
                    input.meshes.len()
                ),
            )
        })?;
        triangles = triangles.saturating_add((mesh.indices.len() / 3) as u64);
    }
    limit("static triangles", triangles, MAX_TRIANGLES)
}

fn check_uv2_present(input: &BakeInput) -> Result<()> {
    let entities: Vec<String> = input
        .instances
        .iter()
        .filter(|i| i.receiver.is_some() && input.meshes[i.mesh].uv2.is_empty())
        .map(|instance| instance.entity.clone())
        .collect();
    if entities.is_empty() {
        return Ok(());
    }
    Err(LightmapError::MissingUv2 { entities })
}

fn mesh_layout(mesh: &BakeMesh, entity: &str) -> Result<MeshLayout> {
    mesh::check(mesh, entity)?;
    let triangles = mesh::triangles_with_area(mesh);
    let rims =
        charts::chart_rims(mesh, &triangles).map_err(|problem| invalid_uv2(entity, problem))?;
    Ok(MeshLayout {
        uv_area: mesh::uv_area(mesh, &triangles),
        triangles,
        rims,
    })
}

/// The edge of a region in texels at 1 texel per metre, before rounding.
fn texels_at_one_per_metre(
    mesh: &BakeMesh,
    layout: &MeshLayout,
    world_from_local: &[[f32; 4]; 4],
    receiver: &BakeReceiver,
    entity: &str,
) -> Result<f64> {
    if !(receiver.density.is_finite() && receiver.density > 0.0) {
        let message = format!("density {} is not above 0", receiver.density);
        return Err(input_error(entity, message));
    }
    if !world_from_local
        .as_flattened()
        .iter()
        .all(|v| v.is_finite())
    {
        return Err(input_error(
            entity,
            "the transform is not finite".to_owned(),
        ));
    }
    let world = Affine::new(world_from_local);
    let mut world_area = 0.0;
    for &triangle in &layout.triangles {
        let Some(local) = corners(mesh, triangle).and_then(|c| pick(&mesh.positions, c)) else {
            continue;
        };
        let positions = local.map(|position| world.point(position));
        // The baker works in `f32`. Within its range, the products below stay finite.
        if !positions
            .as_flattened()
            .iter()
            .all(|v| (*v as f32).is_finite())
        {
            let message = format!("triangle {triangle} is too far away for f32");
            return Err(input_error(entity, message));
        }
        let normal = area_normal(positions);
        world_area += dot(normal, normal).sqrt() / 2.0;
    }
    if layout.uv_area > 0.0 {
        Ok((world_area / layout.uv_area).sqrt() * f64::from(receiver.density))
    } else {
        // No triangle has an area, or a chart without one would have failed.
        Ok(0.0)
    }
}

/// Sizes the regions at `density` texels per metre and packs them; `None` if they do not fit.
fn arrange(
    receivers: &[Receiver<'_>],
    settings: &BakeSettings,
    density: f32,
    texel_budget: u64,
) -> Option<(Vec<[u32; 2]>, Packing)> {
    let sizes = receivers
        .iter()
        .map(|receiver| {
            let edge = (receiver.texels * f64::from(density))
                .ceil()
                .max(MIN_REGION);
            (edge <= f64::from(settings.max_edge)).then_some([edge as u32; 2])
        })
        .collect::<Option<Vec<_>>>()?;
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_unstable_by_key(|&index| {
        let [width, height] = sizes[index];
        (Reverse((height, width)), receivers[index].entity, index)
    });
    let limits = [settings.max_edge, settings.padding];
    let packing = pack::pack(&sizes, &order, limits, texel_budget)?;
    Some((sizes, packing))
}

/// The largest density that `fits`, within the range of the setting, when `requested` does not.
/// The next 1% does not fit, or lies outside the range. `None` if the smallest does not fit.
///
/// Packing is not strictly monotonic: a set can fit although a slightly smaller one does not. So
/// the bisection is followed by steps of 1% for as long as these fit, even past `requested`.
fn largest_fitting(requested: f32, fits: impl Fn(f32) -> bool) -> Option<f32> {
    if !fits(MIN_DENSITY) {
        return None;
    }
    let (mut low, mut high) = (MIN_DENSITY, requested);
    while high - low > low * 0.001 {
        let middle = low + (high - low) * 0.5;
        if fits(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    loop {
        let next = low * 1.01;
        if next > MAX_DENSITY || !fits(next) {
            return Some(low);
        }
        low = next;
    }
}

/// Rejects overlapping charts and collects the warnings, at the final size of every region.
fn check_texels(
    input: &BakeInput,
    receivers: &[Receiver<'_>],
    layouts: &[Option<MeshLayout>],
    sizes: &[[u32; 2]],
) -> Result<Vec<BakeWarning>> {
    let mut spans = 0;
    let mut comparisons = gap::MAX_COMPARISONS;
    let mut warnings = Vec::new();
    for (receiver, &size) in receivers.iter().zip(sizes) {
        let mesh = &input.meshes[receiver.mesh];
        let Some(layout) = &layouts[receiver.mesh] else {
            return Err(LightmapError::Internal("a receiver without a mesh layout"));
        };
        let texels = overlap::overlapping_texels(mesh, &layout.triangles, size, &mut spans)?;
        if texels > 0 {
            return Err(invalid_uv2(receiver.entity, Uv2Problem::Overlap { texels }));
        }
        if let Some(texels) = gap::smallest_gap(mesh, &layout.rims, size, &mut comparisons) {
            warnings.push(BakeWarning::ChartGap {
                entity: receiver.entity.to_owned(),
                texels: texels as f32,
            });
        }
    }
    Ok(warnings)
}

fn invalid_uv2(entity: &str, problem: Uv2Problem) -> LightmapError {
    LightmapError::InvalidUv2 {
        entity: entity.to_owned(),
        problem,
    }
}

fn input_error(entity: &str, message: String) -> LightmapError {
    LightmapError::Input {
        entity: entity.to_owned(),
        message,
    }
}
