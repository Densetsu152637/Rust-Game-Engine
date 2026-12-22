//! The GPU particle layouts and the deterministic simulation step: spawn
//! planning, the shared random generator and the CPU reference.

use super::{ParticleEmitter, REFERENCE_TOLERANCE};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;

/// One particle slot, as the compute shader stores it. A slot is alive
/// exactly when `lifetime > 0`; a dead slot is all zeros.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuParticle {
    /// World position.
    pub position: [f32; 3],
    /// Seconds since spawn.
    pub age: f32,
    /// Velocity in world units per second.
    pub velocity: [f32; 3],
    /// Total life in seconds; zero for a dead slot.
    pub lifetime: f32,
}

impl GpuParticle {
    /// Whether the slot holds a live particle.
    pub fn is_alive(&self) -> bool {
        self.lifetime > 0.0
    }

    /// Whether `self` matches `reference` within [`REFERENCE_TOLERANCE`].
    pub fn matches(&self, reference: &Self) -> bool {
        let close = |a: f32, b: f32| (a - b).abs() <= REFERENCE_TOLERANCE * b.abs().max(1.0);
        (0..3).all(|i| {
            close(self.position[i], reference.position[i])
                && close(self.velocity[i], reference.velocity[i])
        }) && close(self.age, reference.age)
            && close(self.lifetime, reference.lifetime)
    }
}

/// Bytes of one [`GpuParticle`].
pub const PARTICLE_BYTES: u64 = std::mem::size_of::<GpuParticle>() as u64;

/// GPU counters of one emitter (`alive` is recomputed every tick; the others
/// accumulate and wrap at 2^32).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct ParticleCounters {
    /// Live particles after the last tick.
    pub alive: u32,
    /// Particles spawned into a free slot.
    pub spawned: u32,
    /// Spawns dropped because their ring slot was still alive.
    pub dropped: u32,
    /// Particles killed at the end of their lifetime.
    pub killed: u32,
}

/// Bytes of [`ParticleCounters`].
pub const COUNTERS_BYTES: u64 = std::mem::size_of::<ParticleCounters>() as u64;

/// The per-tick emitter parameters, as the compute and draw shaders read
/// them (`Emitter` in `particles_sim.wgsl` and `particles_draw.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct EmitterUniform {
    /// xyz spawn centre, w spawn box half extent.
    pub origin: [f32; 4],
    /// xyz unit axis, w `tan(spread)`.
    pub axis: [f32; 4],
    /// xyz unit tangent, w minimum speed.
    pub tangent: [f32; 4],
    /// xyz unit bitangent, w maximum speed.
    pub bitangent: [f32; 4],
    /// xyz gravity, w drag.
    pub gravity: [f32; 4],
    /// x minimum lifetime, y maximum lifetime, z dt.
    pub life_dt: [f32; 4],
    /// x capacity, y ring head, z spawn count, w seed.
    pub counts: [u32; 4],
    /// x spawn index of this tick's first spawn.
    pub base: [u32; 4],
    /// Linear RGBA at birth.
    pub start_color: [f32; 4],
    /// Linear RGBA at death.
    pub end_color: [f32; 4],
    /// x start size, y end size.
    pub size: [f32; 4],
}

/// Bytes of [`EmitterUniform`].
pub const EMITTER_UNIFORM_BYTES: u64 = std::mem::size_of::<EmitterUniform>() as u64;

/// What one tick spawns: the deterministic result of [`EmitterCursor::plan`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnPlan {
    /// Ring position of the first spawn.
    pub head: u32,
    /// Spawn index of the first spawn (feeds the random streams).
    pub base: u32,
    /// Spawns attempted this tick, at most the capacity.
    pub count: u32,
    /// Spawns beyond the capacity of one tick, dropped without an attempt.
    pub excess: u32,
}

/// The CPU-side clock of one emitter: the fractional spawn carry, the ring
/// head and the number of spawn attempts so far. The GPU path and the
/// reference both advance one of these, so their spawn plans are identical.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EmitterCursor {
    accumulator: f32,
    head: u32,
    attempts: u64,
    rate_limited: u64,
}

impl EmitterCursor {
    /// Plan the spawns of a `dt`-second tick and advance the cursor. Spawn
    /// `k` of the tick targets ring slot `(head + k) % capacity`.
    pub fn plan(&mut self, emitter: &ParticleEmitter, dt: f32) -> SpawnPlan {
        self.accumulator += emitter.spawn_rate * dt;
        let whole = self.accumulator.floor();
        self.accumulator -= whole;
        let requested = whole.min(u32::MAX as f32) as u32;
        let count = requested.min(emitter.capacity);
        let excess = requested - count;
        let plan = SpawnPlan {
            head: self.head,
            base: self.attempts as u32,
            count,
            excess,
        };
        self.head =
            ((u64::from(self.head) + u64::from(count)) % u64::from(emitter.capacity)) as u32;
        self.attempts += u64::from(count);
        self.rate_limited += u64::from(excess);
        plan
    }

    /// Spawn attempts planned so far (each one tried a ring slot).
    pub fn attempts(&self) -> u64 {
        self.attempts
    }

    /// Spawns dropped because a single tick asked for more than the capacity.
    pub fn rate_limited(&self) -> u64 {
        self.rate_limited
    }

    /// Slots that can ever have held a particle: a bound of the live count.
    pub fn high_water(&self, capacity: u32) -> u32 {
        self.attempts.min(u64::from(capacity)) as u32
    }
}

/// The launch basis of `axis` (unit): `(tangent, bitangent)`.
pub fn launch_basis(axis: Vec3) -> (Vec3, Vec3) {
    let helper = if axis.y.abs() < 0.99 {
        Vec3::Y
    } else {
        Vec3::X
    };
    let tangent = axis.cross(helper).normalize();
    (tangent, axis.cross(tangent))
}

/// The uniform of `emitter` for a tick of `dt` seconds with `plan`.
pub fn emitter_uniform(emitter: &ParticleEmitter, plan: &SpawnPlan, dt: f32) -> EmitterUniform {
    let axis = emitter.direction.normalize();
    let (tangent, bitangent) = launch_basis(axis);
    EmitterUniform {
        origin: emitter.position.extend(emitter.spawn_extent).to_array(),
        axis: axis.extend(emitter.spread.tan()).to_array(),
        tangent: tangent.extend(emitter.speed[0]).to_array(),
        bitangent: bitangent.extend(emitter.speed[1]).to_array(),
        gravity: emitter.gravity.extend(emitter.drag).to_array(),
        life_dt: [emitter.lifetime[0], emitter.lifetime[1], dt, 0.0],
        counts: [emitter.capacity, plan.head, plan.count, emitter.seed],
        base: [plan.base, 0, 0, 0],
        start_color: emitter.start_color.to_array(),
        end_color: emitter.end_color.to_array(),
        size: [emitter.size[0], emitter.size[1], 0.0, 0.0],
    }
}

/// PCG output hash; the same function as `pcg` in `particles_sim.wgsl`.
pub fn pcg_hash(v: u32) -> u32 {
    let state = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_653);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

/// A uniform value in `[0, 1)` of random stream `stream` of spawn `n`: 24
/// random bits scaled by 2^-24, exactly representable, so the CPU and GPU
/// values are bit-identical.
pub fn unit_random(seed: u32, n: u32, stream: u32) -> f32 {
    let h = pcg_hash(seed ^ pcg_hash(n ^ pcg_hash(stream)));
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// The particle the emit entry point writes for spawn `k` of the tick
/// described by `uniform`.
pub fn spawn_particle(uniform: &EmitterUniform, k: u32) -> GpuParticle {
    let n = uniform.base[0].wrapping_add(k);
    let seed = uniform.counts[3];
    let random = |stream| unit_random(seed, n, stream);
    let vec3 = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]);
    let lifetime = uniform.life_dt[0] + (uniform.life_dt[1] - uniform.life_dt[0]) * random(0);
    let speed = uniform.tangent[3] + (uniform.bitangent[3] - uniform.tangent[3]) * random(1);
    let a = random(2) * 2.0 - 1.0;
    let b = random(3) * 2.0 - 1.0;
    let direction = (vec3(uniform.axis)
        + uniform.axis[3] * (vec3(uniform.tangent) * a + vec3(uniform.bitangent) * b))
        .normalize();
    let offset = Vec3::new(
        random(4) * 2.0 - 1.0,
        random(5) * 2.0 - 1.0,
        random(6) * 2.0 - 1.0,
    ) * uniform.origin[3];
    GpuParticle {
        position: (vec3(uniform.origin) + offset).to_array(),
        age: 0.0,
        velocity: (direction * speed).to_array(),
        lifetime,
    }
}

/// What the integrate entry point does to one slot.
pub fn integrate_particle(particle: &GpuParticle, uniform: &EmitterUniform) -> IntegrateResult {
    if particle.lifetime <= 0.0 {
        return IntegrateResult::Empty;
    }
    let dt = uniform.life_dt[2];
    let age = particle.age + dt;
    if age >= particle.lifetime {
        return IntegrateResult::Killed;
    }
    let damp = (1.0 - uniform.gravity[3] * dt).max(0.0);
    let gravity = Vec3::new(uniform.gravity[0], uniform.gravity[1], uniform.gravity[2]);
    let velocity = (Vec3::from(particle.velocity) + gravity * dt) * damp;
    let position = Vec3::from(particle.position) + velocity * dt;
    IntegrateResult::Alive(GpuParticle {
        position: position.to_array(),
        age,
        velocity: velocity.to_array(),
        lifetime: particle.lifetime,
    })
}

/// Result of [`integrate_particle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IntegrateResult {
    /// The slot was already dead.
    Empty,
    /// The particle reached the end of its life this step.
    Killed,
    /// The particle after the step.
    Alive(GpuParticle),
}

/// CPU implementation of the exact step the compute passes perform: the
/// reference the GPU state is read back against.
#[derive(Clone, Debug)]
pub struct ParticleReference {
    /// Every slot of the pool.
    pub particles: Vec<GpuParticle>,
    /// The spawn clock.
    pub cursor: EmitterCursor,
    /// The mirrored GPU counters.
    pub counters: ParticleCounters,
}

impl ParticleReference {
    /// An empty pool of `capacity` slots.
    pub fn new(capacity: u32) -> Self {
        Self {
            particles: vec![GpuParticle::default(); capacity as usize],
            cursor: EmitterCursor::default(),
            counters: ParticleCounters::default(),
        }
    }

    /// Move every live particle by `shift`: what the pools do when the floating
    /// origin moves by `-shift`.
    pub fn translate(&mut self, shift: Vec3) {
        for slot in self.particles.iter_mut().filter(|slot| slot.is_alive()) {
            slot.position = (Vec3::from(slot.position) + shift).to_array();
        }
    }

    /// Simulate one tick of `emitter` (whose capacity must equal this
    /// reference's): integrate and kill, then emit. Collisions with scene depth are
    /// not part of the reference.
    pub fn step(&mut self, emitter: &ParticleEmitter, dt: f32) {
        debug_assert_eq!(self.particles.len(), emitter.capacity as usize);
        let plan = self.cursor.plan(emitter, dt);
        let uniform = emitter_uniform(emitter, &plan, dt);
        let mut alive = 0u32;
        for slot in &mut self.particles {
            match integrate_particle(slot, &uniform) {
                IntegrateResult::Empty => {}
                IntegrateResult::Killed => {
                    *slot = GpuParticle::default();
                    self.counters.killed = self.counters.killed.wrapping_add(1);
                }
                IntegrateResult::Alive(next) => {
                    *slot = next;
                    alive += 1;
                }
            }
        }
        for k in 0..plan.count {
            let index =
                ((u64::from(plan.head) + u64::from(k)) % u64::from(emitter.capacity)) as usize;
            if self.particles[index].is_alive() {
                self.counters.dropped = self.counters.dropped.wrapping_add(1);
            } else {
                self.particles[index] = spawn_particle(&uniform, k);
                self.counters.spawned = self.counters.spawned.wrapping_add(1);
                alive += 1;
            }
        }
        self.counters.alive = alive;
    }
}
