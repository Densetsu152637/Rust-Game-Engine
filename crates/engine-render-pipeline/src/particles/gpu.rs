//! The `engine.particles` GPU side: per-emitter pools, the tick entry point
//! that records the compute passes, the blocking readbacks, and the Transparent
//! stage billboard pass.
//!
//! Simulation and drawing share only the pools and their draw lists.
//! [`ParticleShared::advance`] encodes and submits its own commands and is
//! driven by the host's scene tick; the render feature reorders draw lists for
//! its view but never touches the simulation, so any number of views or
//! presentations draw the same state. It also leaves the scene depth of the view for
//! the collisions of the next tick.

use super::bindings::{render_pipeline, storage_entry, uniform_entry};
use super::budget::ParticleBudget;
use super::collide::{COLLIDER_BYTES, Collide, DepthCapture, SceneDepth};
use super::order::{DRAW_ARGS_BYTES, ENTRY_BYTES, origin_shift};
use super::resolution::{Layer, compatible};
use super::shade::{SHADING_BYTES, Shade, is_shaded, sampled_depth_pass, shading_params};
use super::upkeep::{DrawList, Upkeep};
use super::{
    COUNTERS_BYTES, EMITTER_UNIFORM_BYTES, EmitterCursor, GpuParticle, PARTICLE_BYTES,
    ParticleBlend, ParticleCounters, ParticleEmitter, ParticleEmitterReport, ParticleReadback,
    ParticleReport, ParticleTick, ParticleTickReport, ParticleViewReport, WORKGROUP_SIZE,
    emitter_uniform, validate_tick,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Error, Result};
use crate::feature::{FeatureBody, FeatureDescriptor, FeatureRegistry, PipelineFeature, Stage};
use crate::instancing::DrawStats;
use crate::pipeline::names;
use crate::shader::{PARTICLES_DRAW_WGSL, PARTICLES_SIM_WGSL, validate_wgsl};
use crate::view::ViewId;
use engine_render_wgpu::GpuContext;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

/// One live emitter's buffers and CPU clock.
struct EmitterGpu {
    emitter: ParticleEmitter,
    cursor: EmitterCursor,
    ticks: u64,
    params: wgpu::Buffer,
    particles: wgpu::Buffer,
    counters: wgpu::Buffer,
    /// `ColliderUniform`, written by ticks that collide.
    collider: wgpu::Buffer,
    /// `Shading`, written every tick.
    shading: wgpu::Buffer,
    list: DrawList,
    sim_bind: wgpu::BindGroup,
    draw_bind: wgpu::BindGroup,
}

impl EmitterGpu {
    /// Slots that can hold a live particle.
    fn high_water(&self) -> u32 {
        self.cursor.high_water(self.emitter.capacity)
    }
}

#[derive(Default)]
struct State {
    emitters: BTreeMap<String, EmitterGpu>,
    last_tick: Option<u64>,
    simulated_ticks: u64,
    repeated_ticks: u64,
    /// Absolute position of the local origin the pools are stored relative to.
    origin: Option<[f64; 3]>,
    origin_shifts: u64,
    /// What colliding emitters hit in the next tick.
    depth: Option<DepthCapture>,
    budget: Option<ParticleBudget>,
    half_resolution: BTreeSet<String>,
}

/// Pipelines, layouts and state shared by [`crate::ScenePipeline`] and the
/// render feature.
pub(crate) struct ParticleShared {
    gpu: GpuContext,
    sim_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    integrate: wgpu::ComputePipeline,
    emit: wgpu::ComputePipeline,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    collide: Collide,
    shade: Shade,
    upkeep: Upkeep,
    state: Mutex<State>,
    views: Mutex<HashMap<ViewId, ParticleViewReport>>,
}

pub(crate) fn descriptor() -> FeatureDescriptor {
    FeatureDescriptor::new(names::PARTICLES, Stage::Transparent)
        .after(names::TRANSPARENT)
        .disabled_by_default()
}

impl ParticleShared {
    pub fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let gpu = setup.gpu.clone();
        let device = &gpu.device;
        let sim_source = setup.composer.compose(PARTICLES_SIM_WGSL)?;
        validate_wgsl(&sim_source)?;
        let draw_source = setup.composer.compose(PARTICLES_DRAW_WGSL)?;
        validate_wgsl(&draw_source)?;
        let sim_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engine particles simulation"),
            source: wgpu::ShaderSource::Wgsl(sim_source.into()),
        });
        let draw_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engine particles draw"),
            source: wgpu::ShaderSource::Wgsl(draw_source.into()),
        });
        let compute = wgpu::ShaderStages::COMPUTE;
        let vertex = wgpu::ShaderStages::VERTEX;
        let sim_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles simulation"),
            entries: &[
                uniform_entry(0, compute, EMITTER_UNIFORM_BYTES, false),
                storage_entry(1, compute, false),
                storage_entry(2, compute, false),
            ],
        });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles draw"),
            entries: &[
                uniform_entry(0, vertex, EMITTER_UNIFORM_BYTES, false),
                storage_entry(1, vertex, true),
                storage_entry(2, vertex, true),
            ],
        });
        let sim_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine particles simulation"),
            bind_group_layouts: &[Some(&sim_layout)],
            immediate_size: 0,
        });
        let compute_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&sim_pipeline_layout),
                module: &sim_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let integrate = compute_pipeline("integrate");
        let emit = compute_pipeline("emit");
        let draw_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine particles draw"),
            bind_group_layouts: &[Some(&setup.layouts.view), Some(&draw_layout)],
            immediate_size: 0,
        });
        let render_pipeline = |blend| {
            render_pipeline(
                device,
                Some(&draw_pipeline_layout),
                &draw_module,
                ["vs", "fs"],
                blend,
                Some(crate::targets::DEPTH_FORMAT),
            )
        };
        let alpha = render_pipeline(ParticleBlend::Alpha);
        let additive = render_pipeline(ParticleBlend::Additive);
        let collide = Collide::new(setup)?;
        let shade = Shade::new(setup, &draw_layout, &draw_module)?;
        let upkeep = Upkeep::new(setup)?;
        Ok(Self {
            gpu,
            sim_layout,
            draw_layout,
            integrate,
            emit,
            alpha,
            additive,
            collide,
            shade,
            upkeep,
            state: Mutex::new(State::default()),
            views: Mutex::new(HashMap::new()),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| Error::Poisoned("the particle state"))
    }

    pub fn set_budget(&self, budget: Option<ParticleBudget>) -> Result<()> {
        self.lock()?.budget = budget;
        Ok(())
    }

    pub fn set_half_resolution(&self, ids: BTreeSet<String>) -> Result<()> {
        self.lock()?.half_resolution = ids;
        Ok(())
    }

    /// Whether any emitter has spawned (or may have spawned) a particle.
    pub fn has_particles(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.emitters.values().any(|e| e.high_water() > 0))
    }

    pub fn view_report(&self, view: ViewId) -> Option<ParticleViewReport> {
        self.views.lock().ok()?.get(&view).copied()
    }

    pub fn forget_view(&self, view: ViewId) {
        if let Ok(mut views) = self.views.lock() {
            views.remove(&view);
        }
        self.forget_depth(view);
    }

    /// Stop colliding with the depth `view` rendered.
    fn forget_depth(&self, view: ViewId) {
        if let Ok(mut state) = self.lock()
            && state.depth.as_ref().is_some_and(|depth| depth.view == view)
        {
            state.depth = None;
        }
    }

    pub fn report(&self) -> ParticleReport {
        let Ok(state) = self.lock() else {
            return ParticleReport::default();
        };
        ParticleReport {
            simulated_ticks: state.simulated_ticks,
            repeated_ticks: state.repeated_ticks,
            last_tick: state.last_tick,
            origin_shifts: state.origin_shifts,
            emitters: state
                .emitters
                .iter()
                .map(|(id, e)| ParticleEmitterReport {
                    id: id.clone(),
                    capacity: e.emitter.capacity,
                    ticks: e.ticks,
                    spawn_attempts: e.cursor.attempts(),
                    rate_limited: e.cursor.rate_limited(),
                    high_water: e.high_water(),
                })
                .collect(),
        }
    }

    fn create_emitter(&self, emitter: &ParticleEmitter) -> EmitterGpu {
        let device = &self.gpu.device;
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let params = buffer(
            "engine particles emitter",
            EMITTER_UNIFORM_BYTES,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let particles = buffer(
            "engine particles pool",
            PARTICLE_BYTES * u64::from(emitter.capacity),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let counters = buffer(
            "engine particles counters",
            COUNTERS_BYTES,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        );
        let uniform = wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST;
        let collider = buffer("engine particles collider", COLLIDER_BYTES, uniform);
        let shading = buffer("engine particles shading", SHADING_BYTES, uniform);
        let list = self
            .upkeep
            .draw_list(&self.gpu, &particles, emitter.capacity);
        let sim_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine particles simulation"),
            layout: &self.sim_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: particles.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: counters.as_entire_binding(),
                },
            ],
        });
        let draw_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine particles draw"),
            layout: &self.draw_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: particles.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: list.entries.as_entire_binding(),
                },
            ],
        });
        EmitterGpu {
            emitter: emitter.clone(),
            cursor: EmitterCursor::default(),
            ticks: 0,
            params,
            particles,
            counters,
            collider,
            shading,
            list,
            sim_bind,
            draw_bind,
        }
    }

    /// Re-express every pool relative to the local origin at `origin` when it
    /// moved since the last call, in its own submission. The first call only
    /// records the origin.
    fn follow_origin(&self, state: &mut State, origin: [f64; 3], report: &mut ParticleTickReport) {
        let shift = state
            .origin
            .replace(origin)
            .and_then(|previous| origin_shift(previous, origin));
        let Some(shift) = shift.filter(|_| !state.emitters.is_empty()) else {
            return;
        };
        let mut encoder = self.command_encoder("engine particles origin shift");
        {
            let mut pass = compute_pass(&mut encoder, "engine particles origin shift");
            for live in state.emitters.values_mut() {
                // A repeated tick moves pools without replacing their emitters.
                // Keep the coverage center in the same local frame as the slots.
                live.emitter.position += shift;
                self.upkeep
                    .translate(&self.gpu.queue, &mut pass, &live.list, shift);
            }
        }
        self.gpu.queue.submit([encoder.finish()]);
        report.compute_passes += 1;
        report.submissions += 1;
        report.dispatches += state.emitters.len();
        state.origin_shifts += 1;
    }

    fn command_encoder(&self, label: &str) -> wgpu::CommandEncoder {
        self.gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
    }

    /// Advance the simulation by one scene tick; see
    /// [`crate::ScenePipeline::advance_particles`].
    pub fn advance(
        &self,
        tick: &ParticleTick,
        emitters: &[ParticleEmitter],
    ) -> Result<ParticleTickReport> {
        // Everything is checked before any state or GPU change.
        validate_tick(tick, emitters)?;
        let mut state = self.lock()?;
        if state.last_tick == Some(tick.id) {
            state.repeated_ticks += 1;
            let mut report = ParticleTickReport {
                tick: tick.id,
                emitters: state.emitters.len(),
                ..Default::default()
            };
            self.follow_origin(&mut state, tick.origin, &mut report);
            return Ok(report);
        }
        // Emitters that left the set free their buffers; a new id or a
        // changed capacity starts an empty pool.
        state
            .emitters
            .retain(|id, _| emitters.iter().any(|e| &e.id == id));
        // Before new pools exist and before anything spawns at the new origin.
        let mut report = ParticleTickReport {
            tick: tick.id,
            advanced: true,
            emitters: emitters.len(),
            ..Default::default()
        };
        self.follow_origin(&mut state, tick.origin, &mut report);
        for emitter in emitters {
            let stale = state
                .emitters
                .get(&emitter.id)
                .is_none_or(|existing| existing.emitter.capacity != emitter.capacity);
            if stale {
                let created = self.create_emitter(emitter);
                state.emitters.insert(emitter.id.clone(), created);
            }
        }
        if !emitters.is_empty() {
            self.simulate(&mut state, tick, emitters, &mut report)?;
        }
        state.last_tick = Some(tick.id);
        state.simulated_ticks += 1;
        Ok(report)
    }

    fn simulate(
        &self,
        state: &mut State,
        tick: &ParticleTick,
        emitters: &[ParticleEmitter],
        report: &mut ParticleTickReport,
    ) -> Result<()> {
        let mut encoder = self.command_encoder("engine particles tick");
        let depth = state
            .depth
            .as_ref()
            .and_then(|depth| depth.relative_to(tick.origin));
        let batch = state.budget.as_ref().is_some_and(|budget| budget.batch);
        let width = if batch { emitters.len() } else { 1 };
        for group in emitters.chunks(width) {
            // Clears must be outside a compute pass. Validated IDs are unique,
            // so no dispatch in this group reads a different pool's counters.
            for emitter in group {
                let live = &state.emitters[&emitter.id];
                encoder.clear_buffer(&live.counters, 0, Some(4));
            }
            let mut pass = compute_pass(&mut encoder, "engine particles");
            report.compute_passes += 1;
            for emitter in group {
                let live = state
                    .emitters
                    .get_mut(&emitter.id)
                    .context("particle emitter pool vanished")?;
                let plan = live.cursor.plan(emitter, tick.dt);
                report.queued_spawns += plan.count;
                report.rate_limited += plan.excess;
                let uniform = emitter_uniform(emitter, &plan, tick.dt);
                let shading = shading_params(emitter, self.shade.is_soft(emitter));
                let queue = &self.gpu.queue;
                queue.write_buffer(&live.params, 0, bytemuck::bytes_of(&uniform));
                queue.write_buffer(&live.shading, 0, bytemuck::bytes_of(&shading));
                pass.set_bind_group(0, &live.sim_bind, &[]);
                pass.set_pipeline(&self.integrate);
                pass.dispatch_workgroups(emitter.capacity.div_ceil(WORKGROUP_SIZE), 1, 1);
                report.dispatches += 1;
                if self.collide(&mut pass, live, emitter, depth.as_ref(), tick.dt) {
                    report.depth_collisions += 1;
                    report.dispatches += 1;
                    pass.set_bind_group(0, &live.sim_bind, &[]);
                }
                if plan.count > 0 {
                    pass.set_pipeline(&self.emit);
                    pass.dispatch_workgroups(plan.count.div_ceil(WORKGROUP_SIZE), 1, 1);
                    report.dispatches += 1;
                }
                self.upkeep.compact(&mut pass, &live.list);
                report.dispatches += 3; // Count, prefix sum and scatter.
                live.emitter = emitter.clone();
                live.ticks += 1;
            }
        }
        self.gpu.queue.submit([encoder.finish()]);
        report.submissions += 1;
        Ok(())
    }

    /// Record the collisions of `emitter`, whose particles have just moved, with
    /// `depth`; false if it does not collide or there is no depth.
    fn collide(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        live: &EmitterGpu,
        emitter: &ParticleEmitter,
        depth: Option<&SceneDepth>,
        dt: f32,
    ) -> bool {
        let (Some(collision), Some(depth)) = (&emitter.collision, depth) else {
            return false;
        };
        let uniform = depth.uniform(collision, dt);
        self.gpu
            .queue
            .write_buffer(&live.collider, 0, bytemuck::bytes_of(&uniform));
        let bind =
            self.collide
                .bind_group(&self.gpu.device, &live.collider, &live.particles, depth);
        pass.set_bind_group(0, &bind, &[]);
        pass.set_pipeline(&self.collide.pipeline);
        pass.dispatch_workgroups(emitter.capacity.div_ceil(WORKGROUP_SIZE), 1, 1);
        true
    }

    /// Wait for the GPU and read one emitter's pool, counters and draw arguments.
    pub fn read_back(&self, id: &str) -> Result<Option<ParticleReadback>> {
        let state = self.lock()?;
        let Some(live) = state.emitters.get(id) else {
            return Ok(None);
        };
        let pool_bytes = PARTICLE_BYTES * u64::from(live.emitter.capacity);
        let bytes = self.read_buffers(&[
            (&live.particles, pool_bytes),
            (&live.counters, COUNTERS_BYTES),
            (&live.list.args, DRAW_ARGS_BYTES),
        ])?;
        let (particles, rest) = bytes.split_at(pool_bytes as usize);
        let (counters, args) = rest.split_at(COUNTERS_BYTES as usize);
        let counters = bytemuck::pod_collect_to_vec::<u8, ParticleCounters>(counters);
        let args = bytemuck::pod_collect_to_vec::<u8, [u32; 4]>(args);
        Ok(Some(ParticleReadback {
            particles: bytemuck::pod_collect_to_vec::<u8, GpuParticle>(particles),
            counters: counters.first().copied().unwrap_or_default(),
            draw_args: args.first().copied().unwrap_or_default(),
            spawn_attempts: live.cursor.attempts(),
            rate_limited: live.cursor.rate_limited(),
        }))
    }

    /// Wait for the GPU and read the pool slots one emitter draws, in draw order.
    pub fn read_order(&self, id: &str) -> Result<Option<Vec<u32>>> {
        let state = self.lock()?;
        let Some(live) = state.emitters.get(id) else {
            return Ok(None);
        };
        let bytes = self.read_buffers(&[
            (&live.list.args, DRAW_ARGS_BYTES),
            (
                &live.list.entries,
                ENTRY_BYTES * u64::from(live.list.entry_count()),
            ),
        ])?;
        let (args, entries) = bytes.split_at(DRAW_ARGS_BYTES as usize);
        let args = bytemuck::pod_collect_to_vec::<u8, [u32; 4]>(args);
        let [_, instances, ..] = args.first().copied().unwrap_or_default();
        let entries = bytemuck::pod_collect_to_vec::<u8, [u32; 2]>(entries);
        Ok(Some(
            entries
                .into_iter()
                .take(instances as usize)
                .map(|[_, slot]| slot)
                .collect(),
        ))
    }

    /// The first bytes of each buffer, one after the other.
    fn read_buffers(&self, parts: &[(&wgpu::Buffer, u64)]) -> Result<Vec<u8>> {
        let staging = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine particles readback"),
            size: parts.iter().map(|(_, size)| size).sum(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.command_encoder("engine particles readback");
        let mut offset = 0;
        for (buffer, size) in parts {
            encoder.copy_buffer_to_buffer(buffer, 0, &staging, offset, *size);
            offset += size;
        }
        self.gpu.queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.gpu.wait_idle().map_err(Error::external)?;
        receiver
            .recv()
            .context("the particle readback was not mapped")?
            .context("mapping the particle readback")?;
        let mapped = slice.get_mapped_range().map_err(|error| Error::Readback {
            what: "the particle readback",
            error,
        })?;
        let bytes = mapped.to_vec();
        drop(mapped);
        staging.unmap();
        Ok(bytes)
    }
}

fn compute_pass<'e>(encoder: &'e mut wgpu::CommandEncoder, label: &str) -> wgpu::ComputePass<'e> {
    encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some(label),
        timestamp_writes: None,
    })
}

impl ParticleShared {
    fn sort_draws(&self, ctx: &mut FeatureContext<'_>, draws: &[(&EmitterGpu, u32, bool)]) {
        // Additive blending does not depend on the order, and one particle has none.
        let sorted: Vec<_> = draws
            .iter()
            .filter(|(live, slots, _)| live.emitter.blend == ParticleBlend::Alpha && *slots > 1)
            .collect();
        if !sorted.is_empty() {
            let view_from_world = ctx.view.view_from_world();
            let mut pass = compute_pass(ctx.encoder, "engine particles sort");
            for (live, slots, _) in sorted {
                let queue = &self.gpu.queue;
                self.upkeep
                    .sort(queue, &mut pass, &live.list, *slots, view_from_world);
            }
        }
    }

    /// Select the billboard pipeline of `live`, with the group only that one uses.
    fn set_pipeline(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        live: &EmitterGpu,
        scene_depth: &wgpu::TextureView,
        layer: Option<&Layer<'_>>,
    ) {
        let emitter = &live.emitter;
        if is_shaded(emitter) {
            let device = &self.gpu.device;
            let bind = self
                .shade
                .bind_group(device, emitter, &live.shading, scene_depth);
            if layer.is_none() {
                pass.set_pipeline(self.shade.pipeline(emitter.blend));
            }
            pass.set_bind_group(2, &bind, &[]);
        } else {
            pass.set_pipeline(match emitter.blend {
                ParticleBlend::Alpha => &self.alpha,
                ParticleBlend::Additive => &self.additive,
            });
        }
    }
}

struct ParticleFeature {
    shared: Arc<ParticleShared>,
    scratch: Option<crate::targets::Target>,
}

impl PipelineFeature for ParticleFeature {
    fn descriptor(&self) -> FeatureDescriptor {
        descriptor()
    }

    /// The view's depth no longer belongs to the frame it was captured for.
    fn reset_history(&mut self, view: ViewId) {
        self.shared.forget_depth(view);
    }

    fn forget_view(&mut self, view: ViewId) {
        self.shared.forget_view(view);
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let shared = self.shared.clone();
        let scene_depth = ctx.depth()?.view.clone();
        let mut state = shared.lock()?;
        let origin = state.origin.unwrap_or_default();
        state.depth = Some(DepthCapture::new(ctx.view, scene_depth.clone(), origin));
        let mut draws: Vec<_> = state
            .emitters
            .values()
            .filter_map(|live| {
                let instances = live.high_water();
                (instances > 0).then_some((live, instances, false))
            })
            .collect();
        let available = draws.len();
        let estimated_pixels = state.budget.as_ref().map(|budget| {
            let inputs = draws.iter().map(|(live, count, _)| (&live.emitter, *count));
            let (keep, pixels) = budget.select(ctx.view, inputs);
            let mut decisions = keep.into_iter();
            draws.retain(|_| decisions.next().unwrap_or(true));
            pixels
        });
        let mut report = ParticleViewReport {
            skipped: available - draws.len(),
            estimated_pixels,
            emitters_drawn: draws.len(),
            instances: draws.iter().map(|(_, n, _)| *n).sum(),
            ..Default::default()
        };
        for (live, _, half) in &mut draws {
            if state.half_resolution.contains(&live.emitter.id) {
                *half = compatible(
                    &live.emitter,
                    state.budget.as_ref(),
                    shared.shade.is_soft(&live.emitter),
                    ctx.view.render_size,
                );
                report.half_resolution += usize::from(*half);
                report.resolution_fallbacks += usize::from(!*half);
            }
        }
        if report.half_resolution == 0 {
            self.scratch = None;
        }
        shared.sort_draws(ctx, &draws);
        // Never move an alpha draw across a sharp draw to fill a layer.
        let device = &shared.gpu.device;
        for group in draws.chunk_by(|a, b| a.2 == b.2) {
            let layer = group[0].2.then(|| {
                Layer::prepare(
                    &shared.shade.reduced,
                    device,
                    &mut self.scratch,
                    ctx.view.render_size,
                )
            });
            let soft = group
                .iter()
                .any(|(live, _, _)| shared.shade.is_soft(&live.emitter));
            let mut pass = if let Some(layer) = &layer {
                layer.begin(ctx.encoder)
            } else if soft {
                sampled_depth_pass(ctx, "engine particles")?
            } else {
                ctx.scene_pass("engine particles")?
            };
            pass.set_bind_group(0, ctx.view_bind_group, &[]);
            for (live, instances, _) in group {
                shared.set_pipeline(&mut pass, live, &scene_depth, layer.as_ref());
                pass.set_bind_group(1, &live.draw_bind, &[]);
                if shared.upkeep.indirect {
                    pass.draw_indirect(&live.list.args, 0);
                } else {
                    // Entries past the live ones collapse in the vertex shader.
                    pass.draw(0..6, 0..*instances);
                }
            }
            drop(pass);
            if let Some(layer) = layer {
                layer.composite(device, ctx, &scene_depth)?;
                report.composites += 1;
            }
        }
        if !draws.is_empty() {
            ctx.record_draws(DrawStats {
                draw_calls: draws.len() + report.composites,
                instances: report.instances as usize + report.composites,
            });
        }
        if let Ok(mut views) = shared.views.lock() {
            views.insert(ctx.view.id, report);
        }
        Ok(())
    }
}

/// Replace the descriptor-only `engine.particles` of the built-in registry
/// with its implementation.
pub(crate) fn install(registry: &mut FeatureRegistry, shared: Arc<ParticleShared>) -> Result<()> {
    let registered = registry
        .features
        .iter_mut()
        .find(|r| r.descriptor.name == names::PARTICLES)
        .context("built-in feature engine.particles is not registered")?;
    registered.body = FeatureBody::Owned(Box::new(ParticleFeature {
        shared,
        scratch: None,
    }));
    registered.prepared = true;
    Ok(())
}
