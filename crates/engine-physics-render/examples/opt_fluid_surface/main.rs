//! Headless comparison of the proxy draw with and without fluid outputs.

mod timer;

use bevy_ecs::prelude::{Entity, World};
use engine_physics_render::{FluidFeature, FluidSurface, FluidSurfaceSink, PhysicsRenderExtract};
use engine_project::simulation::physics::FluidRender;
use engine_render_pipeline::{
    BoxResult, FeatureContext, GpuContext, LightList, NoHost, OutputTarget, SceneFrame,
    ScenePipeline, ViewData, ViewId, Viewport,
};
use engine_render_wgpu::{DeviceFeatureRequest, OffscreenTarget, WgpuOptions, read_texture_rgba};
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec3};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use timer::Timer;

const SEED: u64 = 17;

fn pool(side: usize, frame: usize) -> PhysicsRenderExtract {
    let mut positions = Vec::with_capacity(side * side + 1);
    let shift = (frame as f32 * 0.15).sin() * 0.1;
    for y in 0..side {
        for x in 0..side {
            let phase = (SEED as usize + x + y + frame) as f32 * 0.3;
            let wave = if frame == 0 { 0.0 } else { phase.sin() * 0.08 };
            let offset = (side - 1) as f32 * 0.5;
            positions.push(Vec3::new(
                (x as f32 - offset) * 0.04 + shift,
                (y as f32 - offset) * 0.04,
                wave - 3.0,
            ));
        }
    }
    positions.push(Vec3::new(0.15 + shift, 1.2, -2.5));
    let count = positions.len();
    let mut extract = PhysicsRenderExtract::default();
    extract.revisions.fluid = frame as u64 + 1;
    extract.data.fluids.insert(
        Entity::from_raw_u32(1).expect("valid entity"),
        FluidRender {
            positions,
            velocities: vec![Vec3::ZERO; count],
            densities: vec![1000.0; count],
            surface: vec![true; count],
            particle_radius: 0.032,
            rest_density: 1000.0,
            capacity: count,
            domain_min: Vec3::splat(-10.0),
            domain_max: Vec3::splat(10.0),
        },
    );
    extract
}

#[derive(Default, Clone)]
struct Coverage(Arc<OnceLock<wgpu::Texture>>);

impl FluidSurfaceSink for Coverage {
    fn requests(&self, view: &ViewData) -> bool {
        view.id == ViewId::MAIN
    }

    fn consume(
        &mut self,
        _: &mut FeatureContext<'_>,
        surface: Result<&FluidSurface, &'static str>,
    ) -> BoxResult<()> {
        let images = surface?;
        self.0.get_or_init(|| images.normal.texture.clone());
        Ok(())
    }
}

struct Run {
    pipeline: ScenePipeline,
    view: ViewData,
    target: OffscreenTarget,
    timer: Option<Timer>,
    coverage: Option<Coverage>,
    world: World,
}

impl Run {
    fn new(gpu: &GpuContext, size: [u32; 2], variant: Variant) -> BoxResult<Self> {
        let mut pipeline = ScenePipeline::new(gpu.clone())?;
        let coverage = (variant == Variant::Candidate).then(Coverage::default);
        let mut feature = FluidFeature::new(Default::default(), Default::default());
        if let Some(coverage) = &coverage {
            feature = feature.with_surface(coverage.clone());
        }
        let timer = Timer::new(gpu);
        if let Some(clock) = &timer {
            feature = feature.with_timestamps(clock.queries.clone());
        }
        pipeline.register(feature)?;
        let projection = glam::camera::rh::proj::directx::perspective(
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            100.0,
        );
        let mut view = ViewData::new(ViewId::MAIN, Mat4::IDENTITY, projection, size, size)?;
        view.ambient = Vec3::ONE;
        Ok(Self {
            pipeline,
            view,
            target: OffscreenTarget::new(gpu, size[0], size[1])?,
            timer,
            coverage,
            world: World::new(),
        })
    }

    fn step(&mut self, gpu: &GpuContext, side: usize, frame: usize) -> BoxResult<Sample> {
        let start = Instant::now();
        self.world.insert_resource(pool(side, frame));
        let extraction_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let size = self.view.render_size;
        let start = Instant::now();
        self.pipeline.render_view(
            &SceneFrame {
                view: &self.view,
                meshes: &[],
                lights: &LightList::default(),
                world: Some(&self.world),
            },
            &OutputTarget {
                view: self.target.view.clone(),
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                size,
                viewport: Viewport::full(size),
            },
            &mut NoHost,
        )?;
        let encoding_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let gpu_ns = self.timer.as_ref().map(|t| t.read(gpu)).transpose()?;
        let mut digest = DefaultHasher::new();
        self.target.read_rgba(gpu)?.hash(&mut digest);
        let (work, gpu_bytes) = if let Some(coverage) = &self.coverage {
            let mask = coverage.0.get().ok_or("missing fluid coverage")?;
            let pixels = read_texture_rgba(gpu, mask, size[0], size[1])?;
            let alpha = pixels.iter().skip(3).step_by(4);
            let wet = alpha.filter(|&&a| a != 0).count();
            assert!(wet > 0 && wet < (size[0] * size[1]) as usize);
            (Some(wet as u64), FluidSurface::bytes(size))
        } else {
            (None, Some(0))
        };
        gpu.check_errors()?;
        Ok(Sample {
            state: digest.finish(),
            extraction_ns,
            encoding_ns,
            gpu_ns,
            gpu_bytes,
            work,
            upload_bytes: Some((side * side + 1) as u64 * 32),
            ..Sample::default()
        })
    }
}

fn main() -> BoxResult<()> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (size, frames) = if full {
        ([1024; 2], 60)
    } else {
        ([128; 2], 3)
    };
    let mut options = WgpuOptions::default();
    let timing = DeviceFeatureRequest::new("fluid").prefer(wgpu::Features::TIMESTAMP_QUERY);
    options.requirements.request(timing)?;
    let gpu = GpuContext::headless_with_options(&options)?;
    let info = gpu.adapter.get_info();
    let mut reports = Vec::new();
    for side in [12, 40, 72] {
        let workload = format!("fluid {side}x{side} pool and droplet");
        let mut conditions = Conditions::new(&workload, SEED, size, "fixed overhead");
        conditions.device = Some(info.name.clone());
        conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
        let report = compare(conditions, frames, |variant| {
            let mut run = Run::new(&gpu, size, variant).expect("initialize fluid renderer");
            let context = &gpu;
            move |frame| run.step(context, side, frame).expect("render fluid frame")
        })?;
        reports.push(report);
    }
    println!("{}", serde_json::to_string(&reports)?);
    Ok(())
}

#[test]
fn pool_has_flat_and_moving_frames_with_identical_topology() {
    let initial = pool(12, 0);
    let moved = pool(12, 1);
    let id = Entity::from_raw_u32(1).unwrap();
    let positions = &initial.data.fluids[&id].positions;
    assert_eq!(positions.len(), 145);
    assert!(positions[..144].iter().all(|p| p.z == -3.0));
    let next = &moved.data.fluids[&id].positions;
    assert_eq!(positions.len(), next.len());
    assert_ne!(positions[0].x, next[0].x);
    assert!(next[..144].iter().any(|p| p.z != -3.0));
}
