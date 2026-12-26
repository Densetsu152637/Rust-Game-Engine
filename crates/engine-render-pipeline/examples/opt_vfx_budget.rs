//! Headless GPU replay. Each JSON line compares one burst profile.

use engine_render_pipeline::particles::ParticleBudget;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::camera::rh::proj::directx::orthographic;
use glam::{Mat4, Vec3, Vec4};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 42;
const DT: f32 = 1.0 / 60.0;

#[derive(Clone, Copy)]
struct Burst {
    count: usize,
    active: usize,
    ticks: usize,
    radius: f32,
}

impl Burst {
    fn emitters(self, capacity: u32) -> Vec<ParticleEmitter> {
        (0..self.count)
            .map(|index| {
                let mut emitter = ParticleEmitter {
                    id: format!("effect-{index:02}"),
                    position: Vec3::new(index as f32 * 0.18 - 1.0, -0.5, -3.0),
                    capacity,
                    gravity: Vec3::ZERO,
                    spawn_rate: if index < self.active { 480.0 } else { 0.0 },
                    seed: SEED as u32 + index as u32,
                    spawn_extent: 0.15,
                    ..Default::default()
                };
                if index == 0 {
                    emitter.id = "warning".into();
                    emitter.start_color = Vec4::new(1.0, 0.0, 0.0, 1.0);
                    emitter.speed = [0.0; 2];
                    emitter.spawn_rate = 60.0;
                } else if index.is_multiple_of(2) {
                    emitter.blend = ParticleBlend::Additive;
                    emitter.size = [0.02; 2];
                    emitter.speed = [2.0, 4.0];
                } else {
                    emitter.size = [self.radius; 2];
                    emitter.soft_distance = 0.25;
                    emitter.start_color = Vec4::splat(0.25);
                }
                emitter
            })
            .collect()
    }
}

fn target(gpu: &GpuContext, size: u32) -> OutputTarget {
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("particle replay"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    OutputTarget {
        view: texture.create_view(&Default::default()),
        format,
        size: [size; 2],
        viewport: Viewport::full([size; 2]),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Experiment {
    Batch,
    Budget,
}

struct Replay<'a> {
    experiment: Experiment,
    gpu: &'a GpuContext,
    pipeline: ScenePipeline,
    view: ViewData,
    output: OutputTarget,
    emitters: Vec<ParticleEmitter>,
    ticks: usize,
    // Per reset, including warmup, one row per frame.
    counters: Vec<Vec<[usize; 4]>>,
}

impl Replay<'_> {
    fn reset(&mut self, variant: Variant, frames: usize) -> BoxResult<()> {
        let tick = ParticleTick {
            id: u64::MAX,
            dt: DT,
            ..Default::default()
        };
        self.pipeline.advance_particles(tick, &[])?;
        let candidate = variant == Variant::Candidate;
        let pixels = u64::from(self.view.render_size[0]).pow(2) * 2;
        let cosmetics = self
            .emitters
            .iter()
            .skip(1)
            .map(|e| (e.id.clone(), u8::from(e.blend == ParticleBlend::Additive)))
            .collect();
        self.pipeline.set_particle_budget(Some(ParticleBudget {
            batch: candidate && self.experiment == Experiment::Batch,
            pixels: if candidate && self.experiment == Experiment::Budget {
                pixels
            } else {
                u64::MAX
            },
            cosmetics,
        }))?;
        self.counters.push(Vec::with_capacity(frames));
        Ok(())
    }

    // Compare the actual GPU slots before timing, without charging readback
    // submissions or waits to the measured frames.
    fn validate_pools(&mut self, frames: usize) -> BoxResult<Vec<Vec<usize>>> {
        self.render()?;
        let empty = self.pipeline.read_scene_hdr(self.view.id)?;
        let mut coverage = Vec::new();
        let mut reference = Vec::new();
        for variant in [Variant::Baseline, Variant::Candidate] {
            self.reset(variant, frames)?;
            let mut changed = Vec::with_capacity(frames);
            for frame in 0..frames {
                self.step(frame)?;
                let image = self.pipeline.read_scene_hdr(self.view.id)?;
                let pixels = image.pixels.iter().zip(&empty.pixels);
                changed.push(pixels.filter(|(a, b)| a != b).count());
                let mut hash = DefaultHasher::new();
                for emitter in &self.emitters {
                    let pool = self
                        .pipeline
                        .read_particles(&emitter.id)?
                        .ok_or("missing pool")?;
                    bytemuck::cast_slice::<_, u8>(&pool.particles).hash(&mut hash);
                    bytemuck::bytes_of(&pool.counters).hash(&mut hash);
                }
                if self.experiment == Experiment::Batch {
                    bytemuck::cast_slice::<_, u8>(&image.pixels).hash(&mut hash);
                }
                if variant == Variant::Baseline {
                    reference.push(hash.finish());
                } else if reference.get(frame) != Some(&hash.finish()) {
                    return Err(format!("validation divergence at frame {frame}").into());
                }
            }
            coverage.push(changed);
        }
        self.counters.clear();
        Ok(coverage)
    }

    fn render(&mut self) -> BoxResult<()> {
        self.pipeline.render_view(
            &SceneFrame {
                view: &self.view,
                meshes: &[],
                lights: &LightList::default(),
                world: None,
            },
            &self.output,
            &mut NoHost,
        )?;
        Ok(())
    }

    fn step(&mut self, frame: usize) -> BoxResult<Sample> {
        let mut hash = DefaultHasher::new();
        let mut work = [0; 4];
        let start = Instant::now();
        for i in 0..self.ticks {
            let tick = ParticleTick {
                id: (frame * self.ticks + i) as u64,
                dt: DT,
                ..Default::default()
            };
            let r = self.pipeline.advance_particles(tick, &self.emitters)?;
            (r.tick, r.advanced, r.queued_spawns, r.rate_limited).hash(&mut hash);
            work[0] += r.compute_passes;
            work[1] += r.dispatches;
            work[2] += r.submissions;
        }
        let simulation_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let start = Instant::now();
        self.render()?;
        let encoding_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        self.gpu.wait_idle()?;
        let view = self
            .pipeline
            .particle_view_report(self.view.id)
            .ok_or("particle pass did not run")?;
        work[3] = view.skipped;
        self.counters.last_mut().ok_or("missing reset")?.push(work);
        Ok(Sample {
            state: hash.finish(),
            simulation_ns,
            encoding_ns,
            work: view.estimated_pixels,
            ..Sample::default()
        })
    }
}

fn run(
    gpu: &GpuContext,
    burst: Burst,
    experiment: Experiment,
    size: u32,
    frames: usize,
) -> BoxResult<()> {
    let projection = orthographic(-2.0, 2.0, -2.0, 2.0, 0.1, 10.0);
    let dims = [size; 2];
    let view = ViewData::new(ViewId::MAIN, Mat4::IDENTITY, projection, dims, dims)?;
    let replay = RefCell::new(Replay {
        experiment,
        gpu,
        pipeline: ScenePipeline::new(gpu.clone())?,
        view,
        output: target(gpu, size),
        emitters: burst.emitters(512),
        ticks: burst.ticks,
        counters: Vec::new(),
    });
    let coverage = replay.borrow_mut().validate_pools(frames)?;
    let name = format!(
        "{experiment:?}: {} emitters, {} active, {} ticks, smoke radius {}",
        burst.count, burst.active, burst.ticks, burst.radius
    );
    let mut conditions = Conditions::new(&name, SEED, [size; 2], "fixed orthographic");
    let info = gpu.adapter.get_info();
    conditions.device = Some(info.name);
    conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
    let failure = RefCell::new(None::<BoxError>);
    let result = compare(conditions, frames, |variant| {
        let active = failure.borrow().is_none();
        if active {
            let reset = replay.borrow_mut().reset(variant, frames);
            if let Err(error) = reset {
                failure.replace(Some(error));
            }
        }
        |frame| {
            if failure.borrow().is_some() {
                return Sample::default();
            }
            replay.borrow_mut().step(frame).unwrap_or_else(|error| {
                failure.replace(Some(error));
                Sample::default()
            })
        }
    });
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    let counters = replay.into_inner().counters;
    let report = result?.json()?;
    let measured = &counters[2..];
    println!(
        r#"{{"timings":{report},"tick_and_draw_work":{measured:?},"changed_pixels":{coverage:?}}}"#
    );
    Ok(())
}

fn main() -> BoxResult<()> {
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    let full = std::env::args().any(|arg| arg == "--full");
    let (size, frames) = if full { (1024, 120) } else { (128, 6) };
    let profiles = [(6, 3, 1, 0.05), (16, 16, 1, 0.3), (16, 12, 4, 0.4)];
    for (count, active, ticks, radius) in profiles {
        let burst = Burst {
            count,
            active,
            ticks,
            radius,
        };
        for experiment in [Experiment::Batch, Experiment::Budget] {
            run(&gpu, burst, experiment, size, frames)?;
        }
    }
    Ok(())
}

#[test]
fn burst_is_valid_and_repeatable_across_tick_groups() {
    let burst = Burst {
        count: MAX_EMITTERS,
        active: 12,
        ticks: 4,
        radius: 0.4,
    };
    let emitters = burst.emitters(512);
    let tick = ParticleTick {
        dt: DT,
        ..Default::default()
    };
    validate_tick(&tick, &emitters).unwrap();
    assert_eq!(emitters[0].id, "warning");
    assert_eq!(emitters, burst.emitters(512));
}
