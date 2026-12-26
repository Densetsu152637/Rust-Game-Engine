//! The path-traced bake.
//!
//! # What a texel holds
//!
//! A texel stands for a surface point `x` with the unit normal `n`, on the side that the receiver
//! asks for. It holds the incident diffuse radiance
//!
//! ```text
//! T(x) = E(x) / pi = 1/pi * integral over the hemisphere about n of L(x, w) * dot(n, w) dw
//! ```
//!
//! in linear RGB. The **pi is already divided out**, so the renderer multiplies with the albedo and
//! nothing else: `albedo * (1 - metallic) * texel * (1 - F)`
//! (`engine-render-pipeline/src/indirect/material.wgsl:45-48`, `:69-70`). Under a sky of the
//! constant radiance 1, an open plane holds 1, not pi. The camera **exposure is applied** exactly
//! once, by the caller: every light, sky and colour of the input is exposed, and nothing here
//! scales it.
//!
//! # What `L` contains
//!
//! | Source | Reaches the texel over | In the map |
//! | --- | --- | --- |
//! | Static light | 0 reflections | only for fully baked lights |
//! | Static light | 1 to `bounces` reflections | yes |
//! | Sky, unlit mesh | 0 to `bounces` reflections | yes |
//!
//! A `Replace` binding drops every other diffuse indirect term (`material.wgsl:67-71`). By default
//! the renderer still draws direct light and highlights. With `bake: all`, the runtime omits the
//! published light from frames using its maps, including its highlights and light on dynamic objects.
//! Unlit meshes still show their own colour (`lit.wgsl:59`). With [`SkyMode::Realtime`](crate::SkyMode::Realtime)
//! the binding is `Add` and the renderer draws the sky light, which lacks sky bounces.
//!
//! The terms cannot overlap inside the estimator either. Lights are not surfaces, so a ray never
//! finds one; they count only where a path samples them. Sky and unlit meshes are never sampled,
//! and count only where a ray ends at them.
//!
//! # The estimator
//!
//! `T(x)` is the mean over `samples` paths. For path number `s`:
//!
//! 1. **First ray.** The direction `w` has the density `p(w) = dot(n, w) / pi`. The integrand of
//!    `T` over this density is `L * dot(n, w) / pi / p(w) = L`: the texel is the plain mean of the
//!    radiance that the first rays find, with no cosine and no pi left over. If `n` is
//!    interpolated and leans away from the face, directions behind the face are mirrored to its
//!    front (`path.rs`).
//! 2. **The ray leaves the scene.** It adds `throughput * sky(w)` and the path ends.
//! 3. **The ray meets an unlit mesh.** It adds `throughput * base colour` and the path ends,
//!    because such a mesh reflects nothing.
//! 4. **The ray meets another surface**, the reflection number `k` of the path. For `k > bounces`
//!    the path ends without light. Otherwise, with `a = base colour * (1 - metallic)`, the surface
//!    is Lambertian with the BRDF `a / pi` about the normal of the face on the side of the ray:
//!    - **Lights.** `throughput * a / pi * E_lights` is added, where `E_lights` is the irradiance
//!      from the static lights at that point. This is the diffuse term of the renderer without
//!      Fresnel (`wgsl/brdf.wgsl:55`, `wgsl/lighting.wgsl:364`). Directional, point and spot lights
//!      arrive from one direction each, so there is nothing to sample. A rectangle is sampled over
//!      its area. Up to 4 lights are all summed; of more, one is chosen with the probability
//!      `p_i = E_i / sum of E_j` before shadows, and `E_i / p_i` is added (`lights.rs`).
//!    - **Next ray.** The direction again has the density `cos / pi`, so the weight of the path
//!      grows by `a / pi * cos / (cos / pi) = a`: `throughput *= a`.
//!
//! After tracing each path, the baker samples only fully baked lights at the receiver using the
//! light selection and shadow tests of step 4. It adds their irradiance on the surface defined
//! by the receiver normal, divided by pi. The renderer supplies the receiver material when sampling the map.
//!
//! There is no Russian roulette: a path has at most `bounces + 1` rays between surfaces, and as
//! many shadow rays per bounce as lights are sampled there. Every random choice is divided by its
//! probability, so apart from the mirrored directions of step 1 the mean has no bias at any number
//! of samples.
//!
//! What the light of a bounce leaves out, compared to the renderer: specular reflection, the
//! Fresnel weight `1 - F` of the diffuse term, interpolated normals and normal maps. All of these
//! agree with the reference path tracer (`engine-render-rt/src/shaders/path_trace.wgsl:43-70`).
//!
//! # Repeatable noise
//!
//! Path `s` of a texel draws from the stream `ray_state(job_seed(receiver seed ^ settings seed,
//! texel), s)` of `engine_bvh::rng`. The first directions come from a lattice instead, shifted at
//! random for each texel and each half of the paths; this keeps the density above and lowers the
//! noise. No stream depends on a thread or a tile, and results are put together in the order of the
//! tiles. So the bytes are the same for any thread count. `sin` and `cos` of the sampling, the only
//! functions that a platform may round its own way, can change the last bits between platforms.
//!
//! # Texels inside solids
//!
//! A texel is invalid if more than half of its first rays reach a *solid* mesh from inside
//! (`solid.rs`), like the floor under a crate. Such texels take the light of their neighbours. A
//! receiver that is baked on its back is never solid: its author wants the inside lit. If a region
//! has no valid texel, the traced values stay.
mod fallback;
mod lights;
mod material;
mod path;
mod scene;
mod sky;
mod solid;

use crate::atlas::geometry::MAX_EDGE;
use crate::denoise::{self, TracedRegion, denoise, denoise_in_steps};
use crate::dilate::dilate;
use crate::error::{LightmapError, Result, Uv2Problem};
use crate::output::{
    AtlasPlan, BakeControl, BakeOutput, BakePhase, BakeProgress, BakeStats, BakeWarning,
    LightmapImage, Region,
};
use crate::seams::fit_seams;
use crate::settings::BakeSettings;
use crate::texels::{Texel, texels};
use crate::types::BakeInput;
use engine_bvh::rng::job_seed;
use lights::Lights;
use material::Materials;
use path::Tracer;
use scene::Scene;
use sky::SkyLight;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Most maps in one `indirect` asset.
const MAX_MAPS: usize = 8;
const MAX_RECEIVERS: usize = 4096;
const MAX_THREADS: usize = 256;
/// Texels that a thread takes at a time.
const TILE: usize = 256;
/// The largest value of the `indirect` asset, which is also the largest half-precision float.
const MAX_RADIANCE: f32 = 65_504.0;
/// Share of filled texels above which the map deserves a look.
const LARGE_FILL: f64 = 0.25;

/// Bakes `plan`. The same input, settings and plan give the same bytes for any thread count.
///
/// The maps hold exposed irradiance / pi from the baked sky, unlit meshes and static light
/// bounces. Lights with [`direct`](crate::BakeLight::direct) also contribute at the receiver.
/// The runtime omits those lights when the camera uses their published maps. `plan` must come
/// from [`plan()`](crate::plan()) with the same input and settings.
///
/// Texels inside solid meshes take the light of their neighbours. Warnings name the regions where
/// these are many or all, and those that stay black.
///
/// [`BakeControl::cancel`] is read before every path, and between the parts of the
/// denoiser. The steps of a report count the scene and the regions in the phase
/// [`BakePhase::Prepare`] and texels in [`BakePhase::Trace`]. In [`BakePhase::Filter`] they count
/// the regions and, if the denoiser runs, each texel once for each of its parts. The callback runs on the worker threads, one of
/// which is the calling thread, so reports can arrive out of order. If it panics on the calling
/// thread, the panic passes through this function.
///
/// # Errors
/// - [`LightmapError::Setting`] if `settings` are not valid or `control` asks for more than 256
///   threads.
/// - [`LightmapError::Unsupported`] if the settings ask for a filter that does not exist yet.
/// - [`LightmapError::Limit`] for more than 4,000,000 triangles over all instances, 1024 lights,
///   1 GiB of textures, 4096 receivers, 8 maps, or a map edge above 2048.
/// - [`LightmapError::Input`] for a value that is not finite, an index, count or size that does not
///   fit the rest of the input, a negative light or sky, a triangle more than 10^9 m from the
///   centre of the scene, or a plan that does not belong to the input.
/// - [`LightmapError::InvalidUv2`] if a receiver has a second UV outside 0..=1.
/// - [`LightmapError::Cancelled`] if the flag was set before the bake ended.
/// - [`LightmapError::Internal`] if the progress callback panicked on another thread.
pub fn bake(
    input: &BakeInput,
    settings: &BakeSettings,
    plan: &AtlasPlan,
    control: &BakeControl<'_>,
) -> Result<BakeOutput> {
    settings.validate()?;
    if control.threads.get() > MAX_THREADS {
        return Err(LightmapError::Setting {
            name: "threads",
            message: format!("{} is outside 1..={MAX_THREADS}", control.threads),
        });
    }
    check_filters(input, settings)?;
    check_plan(input, plan)?;
    let steps = plan.regions.len() as u64 + 1;
    report(control, BakePhase::Prepare, 0, steps)?;
    let sky = SkyLight::new(&input.sky, settings.sky)?;
    let materials = Materials::new(input)?;
    let scene = Scene::new(input)?;
    let lights = Lights::new(input, &scene)?;
    report(control, BakePhase::Prepare, 1, steps)?;
    let mut regions = Vec::with_capacity(plan.regions.len());
    for (index, region) in plan.regions.iter().enumerate() {
        regions.push(TracedRegion {
            region: *region,
            texels: texels(input, region),
            halves: [Vec::new(), Vec::new()],
            valid: Vec::new(),
        });
        report(control, BakePhase::Prepare, index as u64 + 2, steps)?;
    }
    let tracer = Tracer {
        scene: &scene,
        materials: &materials,
        lights: &lights,
        sky: &sky,
        bounces: settings.bounces,
        samples: settings.samples,
        cancel: control.cancel,
    };
    let rays = trace(input, settings, &tracer, &mut regions, control)?;
    let mut output = filter(input, settings, plan, regions, control)?;
    output.stats.rays = rays;
    output.stats.dropped_triangles = scene.dropped;
    Ok(output)
}

fn input_error(entity: &str, message: impl Into<String>) -> LightmapError {
    LightmapError::Input {
        entity: entity.to_owned(),
        message: message.into(),
    }
}

/// Reports progress, and ends the bake if it was cancelled.
fn report(control: &BakeControl<'_>, phase: BakePhase, done: u64, total: u64) -> Result<()> {
    if control.cancel.load(Ordering::Relaxed) {
        return Err(LightmapError::Cancelled);
    }
    (control.progress)(BakeProgress { phase, done, total });
    Ok(())
}

/// Runs the requested filters on nothing, so that one that is not supported fails before the
/// trace and not after it.
fn check_filters(input: &BakeInput, settings: &BakeSettings) -> Result<()> {
    if settings.denoise {
        denoise(&mut TracedRegion {
            region: Region {
                instance: 0,
                lightmap: 0,
                origin: [0, 0],
                size: [0, 0],
            },
            texels: Vec::new(),
            halves: [Vec::new(), Vec::new()],
            valid: Vec::new(),
        })?;
    }
    if settings.seams {
        fit_seams(input, &[], &mut [])?;
    }
    Ok(())
}

/// Checks that the plan has one region for each receiver, that every region lies in its map, and
/// that the regions of a map fit in it together.
fn check_plan(input: &BakeInput, plan: &AtlasPlan) -> Result<()> {
    let limit = |what, value: usize, max: usize| {
        if value <= max {
            return Ok(());
        }
        Err(LightmapError::Limit {
            what,
            value: value as u64,
            max: max as u64,
        })
    };
    limit("receivers", plan.regions.len(), MAX_RECEIVERS)?;
    limit("maps", plan.map_sizes.len(), MAX_MAPS)?;
    for edge in plan.map_sizes.as_flattened() {
        limit("texels along a map edge", *edge as usize, MAX_EDGE as usize)?;
    }
    let receivers = input.instances.iter().enumerate();
    let receivers = receivers.filter(|(_, instance)| instance.receiver.is_some());
    if !receivers
        .map(|(index, _)| index)
        .eq(plan.regions.iter().map(|region| region.instance))
    {
        return Err(input_error(
            "plan",
            "the regions do not match the receivers of the input",
        ));
    }
    for region in &plan.regions {
        let instance = &input.instances[region.instance];
        let inside = plan.map_sizes.get(region.lightmap).is_some_and(|size| {
            [0, 1].iter().all(|&axis: &usize| {
                let end = u64::from(region.origin[axis]) + u64::from(region.size[axis]);
                region.size[axis] > 0 && end <= u64::from(size[axis])
            })
        });
        if !inside {
            return Err(input_error(
                &instance.entity,
                "the region does not lie in a map of the plan",
            ));
        }
        // A missing mesh is reported with the rest of the geometry.
        let Some(mesh) = input.meshes.get(instance.mesh) else {
            continue;
        };
        if mesh.uv2.len() != mesh.positions.len() {
            let message = format!(
                "{} second UV coordinates for {} vertices",
                mesh.uv2.len(),
                mesh.positions.len()
            );
            return Err(input_error(&instance.entity, message));
        }
        let unit = 0.0..=1.0;
        if !mesh.uv2.as_flattened().iter().all(|v| unit.contains(v)) {
            return Err(LightmapError::InvalidUv2 {
                entity: instance.entity.clone(),
                problem: Uv2Problem::OutOfRange,
            });
        }
    }
    check_areas(plan)
}

/// Checks that the regions of each map hold no more texels than the map, so that the maps bound
/// the memory of a bake. Every region must lie in its map.
fn check_areas(plan: &AtlasPlan) -> Result<()> {
    let area = |size: [u32; 2]| u64::from(size[0]) * u64::from(size[1]);
    let mut free: Vec<u64> = plan.map_sizes.iter().map(|&size| area(size)).collect();
    for region in &plan.regions {
        let free = &mut free[region.lightmap];
        *free = free.checked_sub(area(region.size)).ok_or_else(|| {
            input_error("plan", "the regions of a map hold more texels than the map")
        })?;
    }
    Ok(())
}

/// Some texels of one region.
struct Tile {
    region: usize,
    texels: Range<usize>,
}

/// The light of the texels of a tile.
#[derive(Default)]
struct TileLight {
    halves: [Vec<[f32; 3]>; 2],
    valid: Vec<bool>,
    rays: u64,
}

/// Fills `halves` and `valid` of every region, and returns the number of rays.
fn trace(
    input: &BakeInput,
    settings: &BakeSettings,
    tracer: &Tracer<'_>,
    regions: &mut [TracedRegion],
    control: &BakeControl<'_>,
) -> Result<u64> {
    let mut tiles = Vec::new();
    for (region, traced) in regions.iter().enumerate() {
        let count = traced.texels.len();
        tiles.extend((0..count).step_by(TILE).map(|first| Tile {
            region,
            texels: first..(first + TILE).min(count),
        }));
    }
    let total: usize = regions.iter().map(|region| region.texels.len()).sum();
    report(control, BakePhase::Trace, 0, total as u64)?;
    let finished = {
        let regions = &*regions;
        let done = AtomicU64::new(0);
        run_tiles(tiles.len(), control.threads.get(), |index| {
            let Tile { region, texels } = &tiles[index];
            let traced = &regions[*region];
            let count = texels.len() as u64;
            let texels = &traced.texels[texels.clone()];
            let light = trace_tile(input, settings.seed, tracer, &traced.region, texels)?;
            let done = done.fetch_add(count, Ordering::Relaxed) + count;
            (control.progress)(BakeProgress {
                phase: BakePhase::Trace,
                done,
                total: total as u64,
            });
            Some(light)
        })?
    };
    let mut rays = 0;
    for (tile, light) in tiles.iter().zip(finished) {
        let traced = &mut regions[tile.region];
        for (all, part) in traced.halves.iter_mut().zip(light.halves) {
            all.extend(part);
        }
        traced.valid.extend(light.valid);
        rays += light.rays;
    }
    Ok(rays)
}

/// Calls `work` with every number below `count` on up to `threads` threads, the calling one
/// included, and returns the results in order. `None` from `work` means that the bake was
/// cancelled.
fn run_tiles<T: Send>(
    count: usize,
    threads: usize,
    work: impl Fn(usize) -> Option<T> + Sync,
) -> Result<Vec<T>> {
    let next = AtomicUsize::new(0);
    let run = || {
        let mut finished = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            let Some(result) = work(index) else { break };
            finished.push((index, result));
        }
        finished
    };
    let mut panicked = false;
    let mut finished = std::thread::scope(|scope| {
        // If the system refuses a thread, the others do its work.
        let helpers: Vec<_> = (1..threads.min(count))
            .map_while(|_| {
                let builder = std::thread::Builder::new();
                builder.spawn_scoped(scope, run).ok()
            })
            .collect();
        let mut finished = run();
        for helper in helpers {
            match helper.join() {
                Ok(more) => finished.extend(more),
                Err(_) => panicked = true,
            }
        }
        finished
    });
    if panicked {
        return Err(LightmapError::Internal("a worker thread panicked"));
    }
    if finished.len() < count {
        return Err(LightmapError::Cancelled);
    }
    finished.sort_unstable_by_key(|(index, _)| *index);
    Ok(finished.into_iter().map(|(_, result)| result).collect())
}

/// Traces some texels of `region`; `None` if the bake was cancelled.
fn trace_tile(
    input: &BakeInput,
    seed: u64,
    tracer: &Tracer<'_>,
    region: &Region,
    texels: &[Texel],
) -> Option<TileLight> {
    let instance = input.instances.get(region.instance);
    let receiver = instance.and_then(|instance| instance.receiver);
    let seed = receiver.map_or(0, |receiver| receiver.seed) ^ seed;
    let mut tile = TileLight::default();
    for texel in texels {
        let number = texel.at[1] * region.size[0] + texel.at[0];
        let start = tracer.scene.start(input, region.instance, texel);
        let light = tracer.texel(&start, job_seed(seed, number))?;
        for (all, value) in tile.halves.iter_mut().zip(light.halves) {
            all.push(value);
        }
        tile.valid.push(light.valid);
        tile.rays += light.rays;
    }
    Some(tile)
}

/// Turns the traced regions into maps: denoises, writes and fits seams, then fills what is left.
fn filter(
    input: &BakeInput,
    settings: &BakeSettings,
    plan: &AtlasPlan,
    mut regions: Vec<TracedRegion>,
    control: &BakeControl<'_>,
) -> Result<BakeOutput> {
    // The denoiser takes nearly all of the time of this phase, so its steps count by texels.
    let mut done = 0;
    let texels: usize = regions.iter().map(|traced| traced.texels.len()).sum();
    let denoised = if settings.denoise {
        texels as u64 * denoise::STEPS
    } else {
        0
    };
    let steps = denoised + regions.len() as u64;
    report(control, BakePhase::Filter, 0, steps)?;
    let mut stats = BakeStats {
        noise: noise(&regions),
        ..BakeStats::default()
    };
    let mut maps: Vec<LightmapImage> = plan
        .map_sizes
        .iter()
        .map(|&size| LightmapImage {
            size,
            pixels: vec![[0.0; 3]; size[0] as usize * size[1] as usize],
        })
        .collect();
    for traced in &mut regions {
        if settings.denoise {
            let texels = traced.texels.len() as u64;
            denoise_in_steps(traced, || {
                done += texels;
                report(control, BakePhase::Filter, done, steps)
            })?;
        }
        write_region(&mut maps[traced.region.lightmap], traced);
    }
    if settings.seams {
        fit_seams(input, &regions, &mut maps)?;
    }
    let mut warnings = Vec::new();
    for traced in &regions {
        let entity = &input.instances[traced.region.instance].entity;
        let map = &mut maps[traced.region.lightmap];
        stats.covered_texels += traced.texels.len() as u64;
        stats.filled_texels += fill_region(map, traced, settings.padding, entity, &mut warnings);
        done += 1;
        report(control, BakePhase::Filter, done, steps)?;
    }
    Ok(BakeOutput {
        maps,
        regions: plan.regions.clone(),
        stats,
        warnings,
    })
}

/// Half the RMS difference of the two halves over their mean, over all valid texels and channels.
///
/// The halves are independent and each has twice the variance of their mean, so their difference
/// has four times that variance. Half of it is the standard deviation of the mean.
fn noise(regions: &[TracedRegion]) -> f32 {
    let (mut square, mut sum, mut count) = (0.0_f64, 0.0_f64, 0_u64);
    for region in regions {
        let [one, other] = &region.halves;
        let halves = one.iter().zip(other).zip(&region.valid);
        for ((one, other), _) in halves.filter(|(_, valid)| **valid) {
            for (one, other) in one.iter().zip(other) {
                let (one, other) = (f64::from(*one), f64::from(*other));
                square += (one - other) * (one - other);
                sum += (one + other) / 2.0;
                count += 1;
            }
        }
    }
    if sum > 0.0 {
        // The mean is `sum / count` and the mean square `square / count`.
        ((square * count as f64).sqrt() / sum / 2.0) as f32
    } else {
        0.0
    }
}

/// Writes the mean of both halves of every covered texel.
fn write_region(map: &mut LightmapImage, traced: &TracedRegion) {
    let [one, other] = &traced.halves;
    for ((texel, one), other) in traced.texels.iter().zip(one).zip(other) {
        let mean = [0, 1, 2]
            .map(|channel| (one[channel] * 0.5 + other[channel] * 0.5).clamp(0.0, MAX_RADIANCE));
        let index = pixel(map.size, &traced.region, texel);
        map.pixels[index] = mean;
    }
}

fn pixel(map_size: [u32; 2], region: &Region, texel: &Texel) -> usize {
    let [column, row] = [0, 1].map(|axis| (region.origin[axis] + texel.at[axis]) as usize);
    row * map_size[0] as usize + column
}

/// Fills the texels of a region without valid light and its padding, and adds its warnings.
/// Returns the number of covered texels that took the light of their neighbours.
fn fill_region(
    map: &mut LightmapImage,
    traced: &TracedRegion,
    padding: u32,
    entity: &str,
    warnings: &mut Vec<BakeWarning>,
) -> u64 {
    let covered = traced.texels.len();
    if covered == 0 {
        return 0;
    }
    let count = traced.valid.iter().filter(|valid| **valid).count();
    // If no texel is valid, there is nothing to fill from, and the traced light stays.
    let enclosed = count == 0;
    let lit: Vec<&Texel> = traced
        .texels
        .iter()
        .zip(&traced.valid)
        .filter(|(_, valid)| enclosed || **valid)
        .map(|(texel, _)| texel)
        .collect();
    let black = lit
        .iter()
        .all(|texel| map.pixels[pixel(map.size, &traced.region, texel)] == [0.0; 3]);
    let filled = if enclosed { 0 } else { covered - count };
    let share = filled as f64 / covered as f64;
    if enclosed {
        warnings.push(BakeWarning::RegionInsideSolid {
            entity: entity.to_owned(),
        });
    }
    if share > LARGE_FILL {
        warnings.push(BakeWarning::LargeFill {
            entity: entity.to_owned(),
            share: share as f32,
        });
    }
    if black {
        warnings.push(BakeWarning::BlackRegion {
            entity: entity.to_owned(),
        });
    }
    let [width, height] = traced.region.size.map(|edge| edge as usize);
    let mut valid = vec![false; width * height];
    for texel in lit {
        valid[texel.at[1] as usize * width + texel.at[0] as usize] = true;
    }
    dilate(map, &traced.region, &valid, padding);
    filled as u64
}
