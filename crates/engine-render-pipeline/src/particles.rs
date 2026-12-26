//! GPU particles: fixed-capacity emitters simulated by compute passes once
//! per scene tick and drawn as camera-facing billboards.
//!
//! This module is the CPU side of `engine.particles` (see
//! `docs/rendering-particles.md`): the [`ParticleEmitter`] description and its
//! validation, the explicit [`ParticleTick`], the deterministic spawn plan, the
//! GPU uniform layout, the shared random generator, and a CPU
//! [`ParticleReference`] that performs the same step as the compute shader, and
//! the [`reference_order`] alpha-blended particles draw in. The GPU resources, the
//! tick entry point and the render pass live in the private `gpu` module; the
//! draw list, its sort and the origin shift in the private `upkeep` module, the
//! collisions with scene depth in `collide`, and the soft, textured and lit
//! billboards in `shade`.

mod bindings;
mod budget;
mod collide;
mod gpu;
mod order;
mod resolution;
mod settings;
mod shade;
mod sim;
mod upkeep;

use crate::error::{Result, ensure};
use glam::{Vec3, Vec4};

pub use budget::ParticleBudget;
pub(crate) use gpu::{ParticleShared, descriptor, install};
pub use order::{depth_key, reference_order};
use settings::MAX_SOFT_DISTANCE;
pub use settings::{ParticleCollision, ParticleTexture};
pub use sim::{
    COUNTERS_BYTES, EMITTER_UNIFORM_BYTES, EmitterCursor, EmitterUniform, GpuParticle,
    IntegrateResult, PARTICLE_BYTES, ParticleCounters, ParticleReference, SpawnPlan,
    emitter_uniform, integrate_particle, launch_basis, pcg_hash, spawn_particle, unit_random,
};

/// Most live emitters. More is rejected as invalid input.
pub const MAX_EMITTERS: usize = 16;
/// Largest capacity of one emitter, in particles.
pub const MAX_PARTICLES_PER_EMITTER: u32 = 65_536;
/// Largest sum of the capacities of all live emitters.
pub const MAX_TOTAL_PARTICLES: u32 = 262_144;
/// Longest accepted emitter id, in bytes.
pub const MAX_EMITTER_ID_BYTES: usize = 64;
/// Longest simulation step, in seconds. Larger steps are rejected, not split.
pub const MAX_TICK_DT: f32 = 0.25;
/// Largest accepted [`ParticleTick::origin`] component magnitude: any difference
/// of two origins is a finite `f32`.
pub const MAX_PARTICLE_ORIGIN: f64 = 1e30;
/// Largest accepted position or gravity component magnitude.
pub const MAX_PARTICLE_EXTENT: f32 = 100_000.0;
/// Largest spawn rate, in particles per second.
pub const MAX_SPAWN_RATE: f32 = 1_000_000.0;
/// Longest particle lifetime, in seconds.
pub const MAX_LIFETIME: f32 = 3600.0;
/// Largest particle speed, in world units per second.
pub const MAX_SPEED: f32 = 10_000.0;
/// Largest `spread`, in radians (the tangent of the half angle must stay finite).
pub const MAX_SPREAD: f32 = 1.5;
/// Largest billboard half size, in world units.
pub const MAX_PARTICLE_SIZE: f32 = 1000.0;
/// Largest colour channel (HDR scene units).
pub const MAX_PARTICLE_RADIANCE: f32 = 1000.0;
/// Largest drag coefficient, per second.
pub const MAX_DRAG: f32 = 1000.0;
/// Documented GPU versus CPU-reference tolerance of positions and velocities
/// after a handful of ticks: `|gpu - cpu| <= TOLERANCE * max(1, |cpu|)`.
/// Spawn decisions, counts and slots are exact; only floating-point
/// contraction (fused multiply-add) and `normalize` rounding differ.
pub const REFERENCE_TOLERANCE: f32 = 1e-3;
/// Threads per workgroup of the compute entry points that run over slots.
pub const WORKGROUP_SIZE: u32 = 64;

/// How an emitter's billboards combine with the scene colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParticleBlend {
    /// Premultiplied alpha "over". The particles of one emitter blend back to
    /// front for each view, equal depths in slot order; emitters are not sorted
    /// against each other.
    #[default]
    Alpha,
    /// Add `rgb * alpha`. Order independent, so no sort is needed.
    Additive,
}

/// One emitter: a fixed-capacity pool, a spawn rate, and the launch, motion
/// and look of its particles. Positions are world space (after the applied
/// floating origin); particles do not follow the emitter once spawned.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleEmitter {
    /// Stable identity across ticks: 1..=[`MAX_EMITTER_ID_BYTES`] bytes. An id
    /// that disappears frees its buffers; a changed `capacity` restarts it.
    pub id: String,
    /// Spawn centre.
    pub position: Vec3,
    /// Emission axis; finite and nonzero (normalised on use).
    pub direction: Vec3,
    /// Pool size, `1..=MAX_PARTICLES_PER_EMITTER`. Fixed for the life of the
    /// emitter; spawns beyond it are dropped and counted.
    pub capacity: u32,
    /// Particles per second, `0..=MAX_SPAWN_RATE`. Fractions carry over.
    pub spawn_rate: f32,
    /// Lifetime range in seconds, `0 < min <= max <= MAX_LIFETIME`.
    pub lifetime: [f32; 2],
    /// Launch speed range, `0 <= min <= max <= MAX_SPEED`.
    pub speed: [f32; 2],
    /// Half angle of the square-section launch cone in radians,
    /// `0..=MAX_SPREAD`: the launch direction is
    /// `normalize(axis + tan(spread) * (u * tangent + v * bitangent))` with `u`
    /// and `v` uniform in `[-1, 1]`.
    pub spread: f32,
    /// Half size of the axis-aligned spawn box around `position`.
    pub spawn_extent: f32,
    /// Constant acceleration.
    pub gravity: Vec3,
    /// Linear drag per second: velocity is scaled by `max(1 - drag * dt, 0)`.
    pub drag: f32,
    /// Billboard half size at birth and at death (linear in age).
    pub size: [f32; 2],
    /// Linear RGBA at birth and at death (linear in age); alpha `0..=1`. The
    /// surface colour when `lit`; `texture` multiplies it.
    pub start_color: Vec4,
    /// Linear RGBA at death; alpha `0..=1`.
    pub end_color: Vec4,
    /// How billboards combine with the scene.
    pub blend: ParticleBlend,
    /// Seed of the deterministic random streams.
    pub seed: u32,
    /// Collide with the scene depth of the last view that drew particles; `None`
    /// passes through everything.
    pub collision: Option<ParticleCollision>,
    /// Distance in world units, `0..=1000`, over which a billboard fades out as it
    /// nears the scene surface behind it. Zero keeps the hard edge.
    pub soft_distance: f32,
    /// Texture over the whole square billboard, its alpha giving the shape. `None`
    /// draws a disc.
    pub texture: Option<ParticleTexture>,
    /// Light billboards as matte spheres with the view's lights, shadows and ambient
    /// instead of emitting their colour.
    pub lit: bool,
}

impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            id: "emitter".to_owned(),
            position: Vec3::ZERO,
            direction: Vec3::Y,
            capacity: 1024,
            spawn_rate: 100.0,
            lifetime: [1.0, 2.0],
            speed: [1.0, 3.0],
            spread: 0.35,
            spawn_extent: 0.0,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            drag: 0.0,
            size: [0.1, 0.05],
            start_color: Vec4::ONE,
            end_color: Vec4::new(1.0, 1.0, 1.0, 0.0),
            blend: ParticleBlend::Alpha,
            seed: 1,
            collision: None,
            soft_distance: 0.0,
            texture: None,
            lit: false,
        }
    }
}

fn in_range(value: f32, low: f32, high: f32) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}

fn color_ok(color: Vec4) -> bool {
    in_range(color.x, 0.0, MAX_PARTICLE_RADIANCE)
        && in_range(color.y, 0.0, MAX_PARTICLE_RADIANCE)
        && in_range(color.z, 0.0, MAX_PARTICLE_RADIANCE)
        && in_range(color.w, 0.0, 1.0)
}

impl ParticleEmitter {
    /// Reject non-finite values, zero or excess capacity, negative rates,
    /// lifetimes, speeds or sizes, and anything outside the documented
    /// ranges. Pure; does not touch the GPU.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for a value that is not
    /// finite or outside its documented range.
    pub fn validate(&self) -> Result<()> {
        let id = &self.id;
        ensure!(
            (1..=MAX_EMITTER_ID_BYTES).contains(&id.len()),
            "particle emitter ids are 1..={MAX_EMITTER_ID_BYTES} bytes"
        );
        ensure!(
            self.position.is_finite() && self.position.abs().max_element() <= MAX_PARTICLE_EXTENT,
            "emitter {id}: position must be finite and within {MAX_PARTICLE_EXTENT} of the origin"
        );
        let length_squared = self.direction.length_squared();
        ensure!(
            self.direction.is_finite() && length_squared.is_finite() && length_squared > 1e-12,
            "emitter {id}: direction must be finite and nonzero"
        );
        ensure!(
            (1..=MAX_PARTICLES_PER_EMITTER).contains(&self.capacity),
            "emitter {id}: capacity must be 1..={MAX_PARTICLES_PER_EMITTER}, got {}",
            self.capacity
        );
        ensure!(
            in_range(self.spawn_rate, 0.0, MAX_SPAWN_RATE),
            "emitter {id}: spawn_rate must be finite and within 0..={MAX_SPAWN_RATE}"
        );
        ensure!(
            in_range(self.lifetime[0], f32::MIN_POSITIVE, MAX_LIFETIME)
                && in_range(self.lifetime[1], self.lifetime[0], MAX_LIFETIME),
            "emitter {id}: lifetime must satisfy 0 < min <= max <= {MAX_LIFETIME}"
        );
        ensure!(
            in_range(self.speed[0], 0.0, MAX_SPEED)
                && in_range(self.speed[1], self.speed[0], MAX_SPEED),
            "emitter {id}: speed must satisfy 0 <= min <= max <= {MAX_SPEED}"
        );
        ensure!(
            in_range(self.spread, 0.0, MAX_SPREAD),
            "emitter {id}: spread must be within 0..={MAX_SPREAD} radians"
        );
        ensure!(
            in_range(self.spawn_extent, 0.0, MAX_PARTICLE_EXTENT),
            "emitter {id}: spawn_extent must be within 0..={MAX_PARTICLE_EXTENT}"
        );
        ensure!(
            self.gravity.is_finite() && self.gravity.abs().max_element() <= MAX_PARTICLE_EXTENT,
            "emitter {id}: gravity must be finite and within {MAX_PARTICLE_EXTENT} per axis"
        );
        ensure!(
            in_range(self.drag, 0.0, MAX_DRAG),
            "emitter {id}: drag must be within 0..={MAX_DRAG}"
        );
        ensure!(
            self.size
                .iter()
                .all(|s| in_range(*s, 0.0, MAX_PARTICLE_SIZE)),
            "emitter {id}: size must be within 0..={MAX_PARTICLE_SIZE}"
        );
        ensure!(
            color_ok(self.start_color) && color_ok(self.end_color),
            "emitter {id}: colour channels must be within 0..={MAX_PARTICLE_RADIANCE} and alpha within 0..=1"
        );
        ensure!(
            in_range(self.soft_distance, 0.0, MAX_SOFT_DISTANCE),
            "emitter {id}: soft_distance must be within 0..={MAX_SOFT_DISTANCE}"
        );
        self.collision.iter().try_for_each(|c| c.validate(id))
    }
}

/// One step of the particle clock: the host's scene tick.
///
/// The simulation advances exactly when it receives a tick whose `id`
/// differs from the last one it simulated; the same id again is a no-op, so
/// rendering a tick for any number of views or presentations cannot advance
/// it. Ids are opaque: hosts normally pass a monotonically increasing scene
/// tick number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleTick {
    /// Tick identity; a repeated id does not advance.
    pub id: u64,
    /// Seconds simulated by this tick, finite and in `(0, MAX_TICK_DT]`.
    pub dt: f32,
    /// Absolute position of the local origin that emitter positions are relative
    /// to, finite and within [`MAX_PARTICLE_ORIGIN`]. Live particles move once by
    /// `old - new` when it changes. Hosts without a floating origin leave it zero.
    pub origin: [f64; 3],
}

impl ParticleTick {
    /// Check the time step and the origin.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) if `dt` is outside
    /// `(0, MAX_TICK_DT]` or `origin` is not finite or too large.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.dt.is_finite() && self.dt > 0.0 && self.dt <= MAX_TICK_DT,
            "particle tick dt must be finite and within (0, {MAX_TICK_DT}] seconds, got {}",
            self.dt
        );
        ensure!(
            self.origin
                .iter()
                .all(|v| v.is_finite() && v.abs() <= MAX_PARTICLE_ORIGIN),
            "particle tick origin must be finite and within {MAX_PARTICLE_ORIGIN:e}"
        );
        Ok(())
    }
}

/// Validate a tick and the complete emitter set it will simulate: finite
/// values, per-emitter ranges, unique ids, and the emitter and total
/// capacity budgets. Pure.
///
/// # Errors
///
/// Returns [`Error::Invalid`](crate::Error::Invalid) for an invalid tick or
/// emitter, duplicate ids, or more emitters or particles than the budgets allow.
pub fn validate_tick(tick: &ParticleTick, emitters: &[ParticleEmitter]) -> Result<()> {
    tick.validate()?;
    ensure!(
        emitters.len() <= MAX_EMITTERS,
        "at most {MAX_EMITTERS} particle emitters, got {}",
        emitters.len()
    );
    let mut total = 0u64;
    for (index, emitter) in emitters.iter().enumerate() {
        emitter.validate()?;
        ensure!(
            emitters[..index].iter().all(|other| other.id != emitter.id),
            "duplicate particle emitter id {}",
            emitter.id
        );
        total += u64::from(emitter.capacity);
    }
    ensure!(
        total <= u64::from(MAX_TOTAL_PARTICLES),
        "particle capacities total {total}, above the {MAX_TOTAL_PARTICLES} limit"
    );
    Ok(())
}
/// The result of [`crate::ScenePipeline::advance_particles`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParticleTickReport {
    /// The id of the tick passed in.
    pub tick: u64,
    /// False when the tick id repeated the last simulated one (a no-op).
    pub advanced: bool,
    /// Live emitters after the call.
    pub emitters: usize,
    /// Spawns queued on the GPU this call, over all emitters.
    pub queued_spawns: u32,
    /// Spawns dropped this call because one tick asked for more than a pool holds.
    pub rate_limited: u32,
    /// Emitters that collided with scene depth this call. An emitter with
    /// [`ParticleEmitter::collision`] is missing from it, and passed through
    /// everything, when no drawn view provided a depth.
    pub depth_collisions: usize,
    /// Simulation and origin-shift compute passes for this call.
    pub compute_passes: usize,
    /// Dispatches in those passes, including compaction.
    pub dispatches: usize,
    /// Queue submissions for this call, excluding view rendering.
    pub submissions: usize,
}

/// Observable state of the simulation clock and pools.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParticleReport {
    /// Ticks actually simulated since the pipeline was created.
    pub simulated_ticks: u64,
    /// Repeated tick ids ignored.
    pub repeated_ticks: u64,
    /// Id of the last simulated tick.
    pub last_tick: Option<u64>,
    /// Origin changes that moved live pools.
    pub origin_shifts: u64,
    /// One entry per live emitter, in id order.
    pub emitters: Vec<ParticleEmitterReport>,
}

/// CPU-known state of one live emitter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParticleEmitterReport {
    /// The emitter's id.
    pub id: String,
    /// Its pool size.
    pub capacity: u32,
    /// Ticks this emitter has simulated since it was created.
    pub ticks: u64,
    /// Spawn attempts so far (each tried one ring slot).
    pub spawn_attempts: u64,
    /// Spawns dropped before any attempt because a single tick asked for more
    /// than the capacity. Ring-slot drops are in the GPU counters.
    pub rate_limited: u64,
    /// Slots that can ever have held a particle: a bound of the live count.
    pub high_water: u32,
}

/// What the render pass drew for one view in its last frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParticleViewReport {
    /// Emitters with a draw.
    pub emitters_drawn: usize,
    /// Bound of the billboard instances drawn: the sum of the drawn emitters'
    /// [`ParticleEmitterReport::high_water`]. The GPU draws the live ones.
    pub instances: u32,
    /// Cosmetic draws omitted by this view's pixel budget.
    pub skipped: usize,
    /// Estimated billboard pixels drawn, including protected cues. Absent when disabled.
    pub estimated_pixels: Option<u64>,
    /// Retained cosmetic emitters actually rasterized at half width and height.
    pub half_resolution: usize,
    /// Requested, retained emitters kept sharp by the compatibility checks.
    pub resolution_fallbacks: usize,
    /// Full-screen depth-aware composites in draw order.
    pub composites: usize,
}

/// A blocking readback of one emitter, for tests and tools.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleReadback {
    /// Every slot of the pool.
    pub particles: Vec<GpuParticle>,
    /// The GPU counters.
    pub counters: ParticleCounters,
    /// The indirect draw arguments the GPU wrote: vertex count, instance count
    /// (the live particles), first vertex and first instance.
    pub draw_args: [u32; 4],
    /// Spawn attempts planned on the CPU.
    pub spawn_attempts: u64,
    /// Spawns dropped by the per-tick limit.
    pub rate_limited: u64,
}

impl ParticleReadback {
    /// Spawns lost to a full pool: busy ring slots plus per-tick excess.
    pub fn dropped_total(&self) -> u64 {
        u64::from(self.counters.dropped) + self.rate_limited
    }

    /// Slots that are alive.
    pub fn alive_slots(&self) -> u32 {
        self.particles.iter().filter(|p| p.is_alive()).count() as u32
    }
}

#[cfg(test)]
mod tests;
