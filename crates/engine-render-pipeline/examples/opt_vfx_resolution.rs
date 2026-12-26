//! Native GPU replay. The untimed image check runs before the timing sweep.

#[path = "opt_vfx_resolution/fixture.rs"]
mod fixture;
#[path = "opt_vfx_resolution/timer.rs"]
mod timer;

use engine_render_pipeline::particles::ParticleBudget;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use engine_replay::{Conditions, Sample, Variant, compare};
use fixture::{Burst, SEED};
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;
use timer::Timer;

struct Replay {
    gpu: GpuContext,
    pipeline: ScenePipeline,
    timer: Option<Timer>,
    view: ViewData,
    output: OutputTarget,
    quad: Arc<GpuMesh>,
    burst: Burst,
    effects: Vec<ParticleEmitter>,
}

impl Replay {
    fn new(gpu: &GpuContext, burst: Burst, size: u32) -> BoxResult<Self> {
        let mut pipeline = ScenePipeline::new(gpu.clone())?;
        let timer = Timer::install(gpu, &mut pipeline)?;
        let effects = burst.emitters();
        let cosmetics = effects[..=burst.smoke]
            .iter()
            .map(|e| (e.id.clone(), 1))
            .collect();
        pipeline.set_particle_budget(Some(ParticleBudget {
            batch: false,
            pixels: u64::MAX,
            cosmetics,
        }))?;
        Ok(Self {
            gpu: gpu.clone(),
            pipeline,
            timer,
            view: fixture::top_view(ViewId::MAIN, size),
            output: fixture::target(gpu, size),
            quad: fixture::quad(gpu, 1.0),
            burst,
            effects,
        })
    }

    fn select(&mut self, variant: Variant) -> BoxResult<()> {
        let ids = match variant {
            Variant::Baseline => Default::default(),
            Variant::Candidate => self.effects.iter().map(|e| e.id.clone()).collect(),
        };
        self.pipeline.set_half_resolution_particles(ids)?;
        Ok(())
    }

    fn reset(&mut self, variant: Variant) -> BoxResult<()> {
        let tick = ParticleTick {
            id: u64::MAX,
            dt: 1.0 / 60.0,
            ..Default::default()
        };
        self.pipeline.advance_particles(tick, &[])?;
        self.select(variant)
    }

    fn advance(&mut self, frame: usize) -> BoxResult<u64> {
        let mut hash = DefaultHasher::new();
        for i in 0..self.burst.ticks {
            let id = frame * self.burst.ticks + i;
            for (index, smoke) in self.effects[..self.burst.smoke].iter_mut().enumerate() {
                smoke.spawn_rate = if index < self.burst.active && id % 12 < 3 {
                    480.0
                } else {
                    0.0
                };
            }
            let tick = ParticleTick {
                id: id as u64,
                dt: 1.0 / 60.0,
                ..Default::default()
            };
            let r = self.pipeline.advance_particles(tick, &self.effects)?;
            (r.tick, r.advanced, r.queued_spawns, r.rate_limited).hash(&mut hash);
        }
        Ok(hash.finish())
    }

    fn render(&mut self, frame: usize) -> BoxResult<ParticleViewReport> {
        self.pipeline.render_view(
            &SceneFrame {
                view: &self.view,
                meshes: &fixture::meshes(&self.quad, frame),
                lights: &LightList::default(),
                world: None,
            },
            &self.output,
            &mut NoHost,
        )?;
        self.pipeline
            .particle_view_report(self.view.id)
            .ok_or_else(|| "particle stage absent".into())
    }

    fn step(&mut self, frame: usize, work: u64) -> BoxResult<Sample> {
        let start = Instant::now();
        let state = self.advance(frame)?;
        let simulation_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let start = Instant::now();
        self.render(frame)?;
        let encoding_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let gpu_ns = if let Some(timer) = &self.timer {
            Some(timer.nanoseconds(&self.gpu)?)
        } else {
            self.gpu.wait_idle()?;
            None
        };
        Ok(Sample {
            simulation_ns,
            encoding_ns,
            gpu_ns,
            state,
            work: Some(work),
            ..Default::default()
        })
    }

    fn pools(&self) -> BoxResult<(u64, [u64; 2])> {
        let mut hash = DefaultHasher::new();
        let mut counts = [0; 2];
        let size = self.view.render_size[0];
        for (index, emitter) in self.effects.iter().enumerate() {
            let pool = self
                .pipeline
                .read_particles(&emitter.id)?
                .ok_or("missing particle pool")?;
            bytemuck::cast_slice::<_, u8>(&pool.particles).hash(&mut hash);
            bytemuck::bytes_of(&pool.counters).hash(&mut hash);
            let reduced = if index < self.burst.smoke {
                size / 2
            } else {
                size
            };
            for slot in pool.particles.iter().filter(|p| p.is_alive()) {
                counts[0] += fixture::samples(slot, emitter.size[0], size);
                counts[1] += fixture::samples(slot, emitter.size[0], reduced);
            }
        }
        Ok((hash.finish(), counts))
    }

    fn validate(&mut self, frames: usize) -> BoxResult<Metrics> {
        let mut metrics = Metrics::default();
        self.reset(Variant::Baseline)?;
        for frame in 0..frames {
            self.advance(frame)?;
            self.select(Variant::Baseline)?;
            let baseline = self.render(frame)?;
            let reference = self.pipeline.read_scene_hdr(self.view.id)?;
            let pools = self.pools()?;
            self.select(Variant::Candidate)?;
            let candidate = self.render(frame)?;
            let image = self.pipeline.read_scene_hdr(self.view.id)?;
            if baseline.half_resolution != 0
                || candidate.half_resolution != self.burst.active
                || candidate.resolution_fallbacks != 2
                || candidate.composites != 1
                || self.pools()? != pools
            {
                return Err("unexpected resolution, cue count or simulation mutation".into());
            }
            metrics.check(&reference, &image)?;
            metrics.work.push(pools.1);
        }
        Ok(metrics)
    }
}

#[derive(Default)]
struct Metrics {
    work: Vec<[u64; 2]>,
    edge_mae: Vec<f64>,
}

impl Metrics {
    fn check(&mut self, reference: &HdrImage, image: &HdrImage) -> BoxResult<()> {
        let mut seen = [false; 4];
        let mut error = 0.0;
        let mut edges = 0;
        let width = reference.size[0] as usize;
        for (i, (a, b)) in reference.pixels.iter().zip(&image.pixels).enumerate() {
            let protected = [a[0] > 1.0, a[1] > 0.9, a[2] > 1.0];
            if protected.contains(&true) && a != b {
                return Err("opaque silhouette or sharp cue changed".into());
            }
            for (flag, present) in seen.iter_mut().zip(protected) {
                *flag |= present;
            }
            seen[3] |= a[0] > 0.15 && a[0] < 0.9 && b[0] > 0.15 && b[0] < 0.9;
            let delta = (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs();
            if !delta.is_finite() {
                return Err("non-finite HDR result".into());
            }
            if i >= width && i + width < reference.pixels.len() {
                let neighbors = [i - width, i - 1, i + 1, i + width];
                let other_side = |j: &usize| (reference.pixels[*j][1] > 0.9) != protected[1];
                if neighbors.iter().any(other_side) {
                    edges += 1;
                    error += f64::from(delta);
                }
            }
        }
        if !seen.into_iter().all(|flag| flag) || edges == 0 {
            return Err("fixture missing warning, character, sparks, smoke or depth edges".into());
        }
        let mean = error / (3.0 * f64::from(edges));
        if mean > 0.08 {
            return Err(format!("edge mean absolute RGB error {mean} exceeds 0.08").into());
        }
        self.edge_mae.push(mean);
        Ok(())
    }
}

fn run(gpu: &GpuContext, burst: Burst, size: u32, frames: usize) -> BoxResult<()> {
    let replay = RefCell::new(Replay::new(gpu, burst, size)?);
    let metrics = replay.borrow_mut().validate(frames)?;
    let mut conditions = Conditions::new(&format!("{burst:?}"), SEED, [size; 2], "top view");
    let info = gpu.adapter.get_info();
    conditions.device = Some(info.name);
    conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
    let failure = RefCell::new(None::<BoxError>);
    let result = compare(conditions, frames, |variant| {
        if failure.borrow().is_none()
            && let Err(error) = replay.borrow_mut().reset(variant)
        {
            failure.replace(Some(error));
        }
        let column = usize::from(variant == Variant::Candidate);
        let replay = &replay;
        let failure = &failure;
        let counts = &metrics.work;
        move |frame| {
            if failure.borrow().is_some() {
                return Sample::default();
            }
            let work = counts[frame][column];
            let sample = replay.borrow_mut().step(frame, work);
            sample.unwrap_or_else(|error| {
                failure.replace(Some(error));
                Sample::default()
            })
        }
    });
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    let report = result?.json()?;
    let errors = metrics.edge_mae;
    let pixels = u64::from(size).pow(2);
    let composite = format!(r#""candidate_composite_pixels":{pixels}"#);
    println!(r#"{{"timings":{report},"edge_mae":{errors:?},{composite}}}"#);
    Ok(())
}

fn device() -> BoxResult<GpuContext> {
    let timing = DeviceFeatureRequest::new("replay").prefer(wgpu::Features::TIMESTAMP_QUERY);
    let gpu = GpuContext::headless_with_options(&WgpuOptions {
        requirements: GpuRequirements::default().with(timing)?,
        ..Default::default()
    })?;
    Ok(gpu)
}

fn main() -> BoxResult<()> {
    let gpu = device()?;
    let full = std::env::args().any(|arg| arg == "--full");
    let (size, frames) = if full { (1024, 60) } else { (128, 4) };
    for (smoke, active, ticks, radius) in [(4, 2, 1, 0.65), (8, 8, 2, 1.2), (14, 10, 4, 2.0)] {
        let burst = Burst {
            smoke,
            active,
            ticks,
            radius,
        };
        run(&gpu, burst, size, frames)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Vec3, Vec4};

    const BURST: Burst = Burst {
        smoke: 4,
        active: 3,
        ticks: 1,
        radius: 1.25,
    };

    #[test]
    #[ignore = "requires a GPU adapter with read-only depth"]
    fn sharp_alpha_splits_overlapping_smoke_in_draw_order() -> BoxResult<()> {
        let gpu = device()?;
        let mut replay = Replay::new(&gpu, BURST, 128)?;
        let layer = |id: &str, color, soft_distance| ParticleEmitter {
            id: id.into(),
            position: Vec3::new(2.0, 1.0, 0.0),
            capacity: 1,
            spawn_rate: 4.0,
            speed: [0.0; 2],
            gravity: Vec3::ZERO,
            size: [0.5; 2],
            start_color: color,
            end_color: color,
            soft_distance,
            ..Default::default()
        };
        replay.effects = vec![
            layer("smoke-00", Vec4::new(1.0, 0.0, 0.0, 1.0), 0.25),
            layer("smoke-01", Vec4::new(0.0, 0.0, 1.0, 0.5), 0.0),
            layer("smoke-02", Vec4::new(0.0, 1.0, 0.0, 0.5), 0.25),
        ];
        let tick = ParticleTick {
            dt: 0.25,
            ..Default::default()
        };
        replay.pipeline.advance_particles(tick, &replay.effects)?;
        replay.render(0)?;
        let view = replay.view.id;
        let reference = replay.pipeline.read_scene_hdr(view)?.pixel(96, 64);
        // Opaque red, half blue, then half green. Moving blue last swaps G and B.
        assert_eq!(reference, [0.25, 0.5, 0.25, 1.0]);
        replay.select(Variant::Candidate)?;
        let report = replay.render(0)?;
        assert_eq!(report.composites, 2);
        assert_eq!(report.half_resolution, 2);
        assert_eq!(report.resolution_fallbacks, 1);
        let reduced = replay.pipeline.read_scene_hdr(view)?.pixel(96, 64);
        assert_eq!(reduced, reference);
        Ok(())
    }

    #[test]
    fn fixture_is_deterministic_and_cost_counts_overlap() {
        let effects = BURST.emitters();
        assert_eq!(effects, BURST.emitters());
        let tick = ParticleTick {
            dt: 1.0 / 60.0,
            ..Default::default()
        };
        validate_tick(&tick, &effects).unwrap();
        let slot = GpuParticle::default();
        assert_eq!(fixture::samples(&slot, 1.0, 128), 1024);
        assert_eq!(fixture::samples(&slot, 1.0, 64), 256);
    }

    #[test]
    #[ignore = "requires a GPU adapter with read-only depth"]
    fn moving_edges_and_cues_survive_composition() -> BoxResult<()> {
        let gpu = device()?;
        let mut replay = Replay::new(&gpu, BURST, 128)?;
        replay.validate(6)?;
        replay.select(Variant::Baseline)?;
        assert_eq!(replay.render(6)?.half_resolution, 0);
        replay.select(Variant::Candidate)?;
        replay.pipeline.set_particle_budget(None)?;
        assert_eq!(replay.render(6)?.half_resolution, 0);
        Ok(())
    }
}
