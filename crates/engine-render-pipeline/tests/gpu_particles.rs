//! GPU readback tests of `engine.particles`. Run with
//! `cargo test -p engine-render-pipeline --test gpu_particles -- --ignored --test-threads=1`.
//!
//! Simulation tests read the pools back and compare them with the seeded CPU
//! `ParticleReference`: counters and slot liveness exactly, positions and
//! velocities within `REFERENCE_TOLERANCE`. Rendering tests use an unlit grey
//! floor (y = 0) seen by an orthographic top view, 8 pixels per metre at the
//! default 64 x 64 / 8 m view; screen right is +X and screen down is +Z.

#[path = "gpu_particles/budget.rs"]
mod budget;

use engine_render_pipeline::BoxResult as Result;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Vec3, Vec4};
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

const GREY: f32 = 0.5;

fn gpu() -> Result<GpuContext> {
    Ok(GpuContext::headless_with_options(&WgpuOptions::default())?)
}

/// A horizontal square (`half` metres) facing +Y.
fn quad(gpu: &GpuContext, half: f32) -> Arc<GpuMesh> {
    let vertex = |x, z| EngineVertex {
        position: [x, 0.0, z],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 1.0, 0.0],
    };
    GpuMesh::from_engine_vertices(
        &gpu.device,
        "particle test quad",
        &[
            vertex(-half, -half),
            vertex(half, -half),
            vertex(half, half),
            vertex(-half, half),
        ],
        &[0, 3, 2, 0, 2, 1],
    )
    .unwrap()
}

fn unlit<'a>(id: &'a str, mesh: &Arc<GpuMesh>, world: Mat4, tint: [f32; 3]) -> SceneMesh<'a> {
    SceneMesh {
        id,
        mesh: mesh.clone(),
        world_from_local: world,
        shader: None,
        params: MaterialParams {
            tint: [tint[0], tint[1], tint[2], 1.0],
            unlit: true,
            ..Default::default()
        },
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    }
}

/// An orthographic camera looking straight down from 10 m, 8 m across.
fn top_view(id: ViewId, size: u32) -> ViewData {
    let extent = 8.0;
    let projection = glam::camera::rh::proj::directx::orthographic(
        -extent * 0.5,
        extent * 0.5,
        -extent * 0.5,
        extent * 0.5,
        0.1,
        20.0,
    );
    let world_from_view =
        Mat4::from_translation(Vec3::Y * 10.0) * Mat4::from_rotation_x(-FRAC_PI_2);
    ViewData::new(id, world_from_view, projection, [size; 2], [size; 2]).unwrap()
}

fn target(gpu: &GpuContext, size: u32) -> OutputTarget {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("particle test target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    OutputTarget {
        view: texture.create_view(&Default::default()),
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        size: [size; 2],
        viewport: Viewport::full([size; 2]),
    }
}

struct Rig {
    gpu: GpuContext,
    pipeline: ScenePipeline,
    floor: Arc<GpuMesh>,
}

impl Rig {
    fn new() -> Result<Self> {
        let gpu = gpu()?;
        let pipeline = ScenePipeline::new(gpu.clone())?;
        let floor = quad(&gpu, 20.0);
        Ok(Self {
            gpu,
            pipeline,
            floor,
        })
    }

    /// Render the floor plus `extra` meshes into view `id` at `size`.
    fn render(
        &mut self,
        id: ViewId,
        size: u32,
        extra: &[SceneMesh<'_>],
    ) -> Result<(HdrImage, ViewReport)> {
        let mut meshes = vec![unlit("floor", &self.floor, Mat4::IDENTITY, [GREY; 3])];
        meshes.extend(extra.iter().cloned());
        let report = self.render_as(&top_view(id, size), &meshes)?;
        Ok((self.pipeline.read_scene_hdr(id)?, report))
    }

    /// Render `meshes` as `view` sees them.
    fn render_as(&mut self, view: &ViewData, meshes: &[SceneMesh<'_>]) -> Result<ViewReport> {
        let output = target(&self.gpu, view.output_size[0]);
        Ok(self.pipeline.render_view(
            &SceneFrame {
                view,
                meshes,
                lights: &LightList::default(),
                world: None,
            },
            &output,
            &mut NoHost,
        )?)
    }

    fn tick(
        &mut self,
        id: u64,
        dt: f32,
        emitters: &[ParticleEmitter],
    ) -> Result<ParticleTickReport> {
        self.tick_at(id, dt, [0.0; 3], emitters)
    }

    /// [`Self::tick`] with emitters relative to the local origin at `origin`.
    fn tick_at(
        &mut self,
        id: u64,
        dt: f32,
        origin: [f64; 3],
        emitters: &[ParticleEmitter],
    ) -> Result<ParticleTickReport> {
        Ok(self
            .pipeline
            .advance_particles(ParticleTick { id, dt, origin }, emitters)?)
    }

    /// The live slots of emitter `id`, ascending, after checking that the
    /// indirect draw covers exactly them.
    #[track_caller]
    fn checked_live_slots(&self, id: &str) -> Vec<u32> {
        let readback = self.pipeline.read_particles(id).unwrap().unwrap();
        let live: Vec<u32> = (0u32..)
            .zip(&readback.particles)
            .filter(|(_, particle)| particle.is_alive())
            .map(|(slot, _)| slot)
            .collect();
        assert_eq!(readback.counters.alive as usize, live.len());
        assert_eq!(readback.draw_args, [6, live.len() as u32, 0, 0]);
        let mut drawn = self.pipeline.read_particle_order(id).unwrap().unwrap();
        drawn.sort_unstable();
        assert_eq!(drawn, live, "every live slot is drawn once");
        live
    }
}

/// A busy emitter whose pool overflows its 64 slots, so the reference
/// comparison covers spawning, motion, drag, kills and ring-slot drops.
fn fountain(id: &str, seed: u32) -> ParticleEmitter {
    ParticleEmitter {
        id: id.to_owned(),
        position: Vec3::new(0.5, 1.0, -0.25),
        direction: Vec3::new(0.2, 1.0, 0.1),
        capacity: 64,
        spawn_rate: 200.0,
        lifetime: [0.3, 0.6],
        speed: [1.0, 4.0],
        spread: 0.4,
        spawn_extent: 0.1,
        gravity: Vec3::new(0.0, -2.0, 0.0),
        drag: 0.5,
        seed,
        ..Default::default()
    }
}

/// One stationary red particle (half size 1 m) at height `y` over the origin.
fn dot(y: f32) -> ParticleEmitter {
    ParticleEmitter {
        id: "dot".to_owned(),
        position: Vec3::new(0.0, y, 0.0),
        capacity: 4,
        spawn_rate: 4.0,
        lifetime: [100.0, 100.0],
        speed: [0.0, 0.0],
        spread: 0.0,
        gravity: Vec3::ZERO,
        size: [1.0, 1.0],
        start_color: Vec4::new(1.0, 0.0, 0.0, 1.0),
        end_color: Vec4::new(1.0, 0.0, 0.0, 1.0),
        ..Default::default()
    }
}

#[track_caller]
fn assert_matches_reference(
    pipeline: &ScenePipeline,
    id: &str,
    reference: &ParticleReference,
    label: &str,
) {
    let readback = pipeline.read_particles(id).unwrap().expect("live emitter");
    assert_eq!(
        readback.counters, reference.counters,
        "{label}: alive, spawned, dropped and killed counts are exact"
    );
    assert_eq!(
        readback.spawn_attempts,
        reference.cursor.attempts(),
        "{label}"
    );
    assert_eq!(
        readback.rate_limited,
        reference.cursor.rate_limited(),
        "{label}"
    );
    assert_eq!(
        readback.particles.len(),
        reference.particles.len(),
        "{label}"
    );
    assert_eq!(
        readback.alive_slots(),
        reference.counters.alive,
        "{label}: alive count equals the alive slots"
    );
    for (slot, (gpu, cpu)) in readback
        .particles
        .iter()
        .zip(&reference.particles)
        .enumerate()
    {
        assert_eq!(
            gpu.is_alive(),
            cpu.is_alive(),
            "{label}: slot {slot} liveness"
        );
        assert!(
            gpu.matches(cpu),
            "{label}: slot {slot} differs beyond the tolerance\n gpu {gpu:?}\n cpu {cpu:?}"
        );
    }
}

fn changed_pixels(a: &HdrImage, b: &HdrImage) -> usize {
    a.pixels
        .iter()
        .zip(&b.pixels)
        .filter(|(x, y)| x != y)
        .count()
}

fn close(a: [f32; 4], b: [f32; 4], tolerance: f32) -> bool {
    a.iter().zip(&b).all(|(x, y)| (x - y).abs() <= tolerance)
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn gpu_state_matches_the_seeded_cpu_reference_after_n_ticks() -> Result<()> {
    let mut rig = Rig::new()?;
    let emitter = fountain("fountain", 42);
    let dt = 0.05;
    let mut reference = ParticleReference::new(emitter.capacity);
    for tick in 1..=24u64 {
        let report = rig.tick(tick, dt, std::slice::from_ref(&emitter))?;
        assert!(report.advanced);
        reference.step(&emitter, dt);
        if matches!(tick, 1 | 2 | 5 | 8 | 12 | 24) {
            assert_matches_reference(
                &rig.pipeline,
                "fountain",
                &reference,
                &format!("tick {tick}"),
            );
        }
    }
    // The run exercised every path: lifetimes expired and the pool overflowed.
    let final_counters = reference.counters;
    assert!(final_counters.killed > 0, "{final_counters:?}");
    assert!(final_counters.dropped > 0, "{final_counters:?}");
    assert!(final_counters.alive <= 64);

    // A different seed gives a different (but still reference-exact) pool.
    let other = fountain("other", 7);
    let mut other_reference = ParticleReference::new(other.capacity);
    for tick in 25..=30u64 {
        rig.tick(tick, dt, &[emitter.clone(), other.clone()])?;
        reference.step(&emitter, dt);
        other_reference.step(&other, dt);
    }
    assert_matches_reference(&rig.pipeline, "fountain", &reference, "first of two");
    assert_matches_reference(&rig.pipeline, "other", &other_reference, "second of two");
    let first = rig.pipeline.read_particles("fountain")?.unwrap();
    let second = rig.pipeline.read_particles("other")?.unwrap();
    assert_ne!(first.particles, second.particles, "seeds change the state");
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn a_moving_emitter_spawns_where_it_is_at_each_tick() -> Result<()> {
    let mut rig = Rig::new()?;
    let mut emitter = fountain("mover", 3);
    let mut reference = ParticleReference::new(emitter.capacity);
    for tick in 1..=10u64 {
        emitter.position.x = tick as f32 * 0.5;
        rig.tick(tick, 0.05, std::slice::from_ref(&emitter))?;
        reference.step(&emitter, 0.05);
    }
    assert_matches_reference(&rig.pipeline, "mover", &reference, "moving emitter");
    let xs: Vec<f32> = rig
        .pipeline
        .read_particles("mover")?
        .unwrap()
        .particles
        .iter()
        .filter(|p| p.is_alive())
        .map(|p| p.position[0])
        .collect();
    let (low, high) = xs
        .iter()
        .fold((f32::MAX, f32::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
    assert!(
        high - low > 1.0,
        "particles trail the emitter: {low}..{high}"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn repeated_ticks_and_extra_views_do_not_advance_the_simulation() -> Result<()> {
    let mut rig = Rig::new()?;
    let emitter = fountain("fountain", 42);
    for tick in 1..=3u64 {
        rig.tick(tick, 0.05, std::slice::from_ref(&emitter))?;
    }
    let before = rig.pipeline.read_particles("fountain")?.unwrap();
    let report = rig.pipeline.particle_report();
    assert_eq!((report.simulated_ticks, report.repeated_ticks), (3, 0));
    assert_eq!(report.last_tick, Some(3));

    // The same tick id again, even with different input, is a no-op.
    let mut changed = emitter.clone();
    changed.position.y = 3.0;
    let repeat = rig.tick(3, 0.05, &[changed])?;
    assert!(!repeat.advanced);
    assert_eq!(rig.pipeline.read_particles("fountain")?.unwrap(), before);

    // Render the tick for three views of different sizes and several frames
    // each (eyes, split screen and presentation passes all look like this).
    for (id, size) in [(ViewId::MAIN, 64), (ViewId(2), 32), (ViewId(3), 64)] {
        for _ in 0..3 {
            let (_, view_report) = rig.render(id, size, &[])?;
            assert_eq!(
                view_report.features.get(names::PARTICLES).unwrap().activity,
                Activity::Ran
            );
        }
        let view = rig.pipeline.particle_view_report(id).unwrap();
        assert_eq!(view.emitters_drawn, 1, "view {id:?}");
        assert!(view.instances > 0);
    }
    assert_eq!(rig.pipeline.read_particles("fountain")?.unwrap(), before);
    let report = rig.pipeline.particle_report();
    assert_eq!((report.simulated_ticks, report.repeated_ticks), (3, 1));
    assert_eq!(report.emitters[0].ticks, 3);

    // Only a new tick id advances, exactly once.
    let next = rig.tick(4, 0.05, std::slice::from_ref(&emitter))?;
    assert!(next.advanced);
    assert_ne!(rig.pipeline.read_particles("fountain")?.unwrap(), before);
    let report = rig.pipeline.particle_report();
    assert_eq!((report.simulated_ticks, report.last_tick), (4, Some(4)));

    // Closing a view drops its report; the simulation is untouched.
    rig.pipeline.forget_view(ViewId(2));
    assert_eq!(rig.pipeline.particle_view_report(ViewId(2)), None);
    assert_eq!(rig.pipeline.particle_report().simulated_ticks, 4);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn overflow_keeps_the_pool_at_capacity_and_counts_dropped_spawns() -> Result<()> {
    let mut rig = Rig::new()?;
    let mut emitter = fountain("overflow", 5);
    emitter.capacity = 16;
    emitter.spawn_rate = 2000.0;
    emitter.lifetime = [100.0, 100.0];
    let mut reference = ParticleReference::new(16);
    for tick in 1..=3u64 {
        rig.tick(tick, 0.05, std::slice::from_ref(&emitter))?;
        reference.step(&emitter, 0.05);
    }
    let readback = rig.pipeline.read_particles("overflow")?.unwrap();
    // 100 spawns asked per tick, 16 tried: the first tick fills the pool and
    // every later try finds a live slot.
    assert_eq!(readback.counters.alive, 16);
    assert_eq!(readback.alive_slots(), 16);
    assert_eq!(readback.particles.len(), 16, "the pool never grows");
    assert_eq!(readback.counters.spawned, 16);
    assert_eq!(readback.counters.dropped, 32);
    assert_eq!(readback.rate_limited, 3 * 84);
    assert_eq!(
        u64::from(readback.counters.spawned) + readback.dropped_total(),
        300,
        "every requested spawn is spawned or counted as dropped"
    );
    assert_matches_reference(&rig.pipeline, "overflow", &reference, "overflow");
    let report = rig.pipeline.particle_report();
    assert_eq!(report.emitters[0].spawn_attempts, 48);
    assert_eq!(report.emitters[0].high_water, 16);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn invalid_input_is_rejected_before_anything_changes() -> Result<()> {
    let mut rig = Rig::new()?;
    let good = fountain("good", 1);
    rig.tick(1, 0.05, std::slice::from_ref(&good))?;
    let before = rig.pipeline.read_particles("good")?.unwrap();

    let mut nan = good.clone();
    nan.position.x = f32::NAN;
    let mut no_capacity = good.clone();
    no_capacity.capacity = 0;
    let mut too_big = good.clone();
    too_big.capacity = MAX_PARTICLES_PER_EMITTER + 1;
    let mut negative_rate = good.clone();
    negative_rate.spawn_rate = -1.0;
    let mut negative_lifetime = good.clone();
    negative_lifetime.lifetime = [-1.0, 1.0];
    for (name, emitters) in [
        ("non-finite", vec![nan]),
        ("zero capacity", vec![no_capacity]),
        ("excess capacity", vec![too_big]),
        ("negative rate", vec![negative_rate]),
        ("negative lifetime", vec![negative_lifetime]),
        ("duplicate ids", vec![good.clone(), good.clone()]),
        (
            "too many emitters",
            (0..=MAX_EMITTERS)
                .map(|i| ParticleEmitter {
                    id: format!("e{i}"),
                    capacity: 1,
                    ..good.clone()
                })
                .collect(),
        ),
    ] {
        assert!(rig.tick(2, 0.05, &emitters).is_err(), "{name}");
    }
    for dt in [0.0, -0.05, f32::NAN, f32::INFINITY, MAX_TICK_DT * 2.0] {
        assert!(
            rig.tick(2, dt, std::slice::from_ref(&good)).is_err(),
            "dt {dt}"
        );
    }
    for origin in [f64::NAN, f64::INFINITY] {
        let moved = rig.tick_at(2, 0.05, [origin, 0.0, 0.0], std::slice::from_ref(&good));
        assert!(moved.is_err(), "origin {origin}");
    }
    // Nothing was simulated, freed or created by the rejected calls.
    let report = rig.pipeline.particle_report();
    assert_eq!((report.simulated_ticks, report.last_tick), (1, Some(1)));
    assert_eq!(report.emitters.len(), 1);
    assert_eq!(rig.pipeline.read_particles("good")?.unwrap(), before);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn particles_change_pixels_where_expected_and_no_particles_is_the_baseline() -> Result<()> {
    let mut rig = Rig::new()?;
    let (baseline, base_report) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        base_report.features.get(names::PARTICLES).unwrap().activity,
        Activity::Disabled,
        "no emitters, no pass"
    );
    assert_eq!(rig.pipeline.particle_view_report(ViewId::MAIN), None);

    // An emitter that has not spawned anything yet draws nothing either.
    let mut idle = dot(1.0);
    idle.spawn_rate = 0.0;
    rig.tick(1, 0.25, &[idle])?;
    let (still_baseline, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(still_baseline.pixels, baseline.pixels);

    // One alpha-blended red disc of radius 1 m (8 px) at the centre.
    rig.tick(2, 0.25, &[dot(1.0)])?;
    let (image, report) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        report.features.get(names::PARTICLES).unwrap().activity,
        Activity::Ran
    );
    assert!(
        close(
            image.pixel(32, 32),
            [1.0, 0.0, 0.0, image.pixel(32, 32)[3]],
            0.01
        ),
        "opaque red over the floor: {:?}",
        image.pixel(32, 32)
    );
    assert!(close(
        image.pixel(35, 33),
        [1.0, 0.0, 0.0, image.pixel(35, 33)[3]],
        0.01
    ));
    for (x, y) in [
        (2, 2),
        (60, 60),
        (32, 8),
        (32, 56),
        (8, 32),
        (56, 32),
        (45, 32),
    ] {
        assert_eq!(
            image.pixel(x, y),
            baseline.pixel(x, y),
            "({x}, {y}) is outside"
        );
    }
    let changed = changed_pixels(&baseline, &image);
    assert!(
        (180..=215).contains(&changed),
        "an 8 px radius disc is about 201 pixels, got {changed}"
    );

    // Additive: the floor stays and the red adds on top.
    let mut additive = dot(1.0);
    additive.id = "glow".to_owned();
    additive.blend = ParticleBlend::Additive;
    rig.tick(3, 0.25, &[additive])?;
    let (glow, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let floor = baseline.pixel(32, 32);
    assert!(
        close(
            glow.pixel(32, 32),
            [floor[0] + 1.0, floor[1], floor[2], floor[3]],
            0.02
        ),
        "additive red on grey: {:?} over {floor:?}",
        glow.pixel(32, 32)
    );
    assert_eq!(glow.pixel(2, 2), baseline.pixel(2, 2));

    // Removing the emitter restores the baseline.
    rig.tick(4, 0.25, &[])?;
    let (restored, report) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(restored.pixels, baseline.pixels);
    assert_eq!(
        report.features.get(names::PARTICLES).unwrap().activity,
        Activity::Disabled
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn nearer_geometry_occludes_particles() -> Result<()> {
    let mut rig = Rig::new()?;
    // A blue roof over x < 0, 1 m above the particle and nearer the camera.
    let roof_mesh = quad(&rig.gpu, 20.0);
    let roof = unlit(
        "roof",
        &roof_mesh,
        Mat4::from_translation(Vec3::new(-20.0, 2.0, 0.0)),
        [0.0, 0.0, 1.0],
    );
    let (roofed, _) = rig.render(ViewId::MAIN, 64, std::slice::from_ref(&roof))?;
    rig.tick(1, 0.25, &[dot(1.0)])?;
    let (image, _) = rig.render(ViewId::MAIN, 64, std::slice::from_ref(&roof))?;
    // Left of the centre the roof hides the disc; right of it the disc shows.
    assert_eq!(
        image.pixel(28, 32),
        roofed.pixel(28, 32),
        "hidden by the roof"
    );
    assert!(close(
        roofed.pixel(28, 32),
        [0.0, 0.0, 1.0, roofed.pixel(28, 32)[3]],
        0.01
    ));
    assert!(
        close(
            image.pixel(36, 32),
            [1.0, 0.0, 0.0, image.pixel(36, 32)[3]],
            0.01
        ),
        "visible right of the roof edge: {:?}",
        image.pixel(36, 32)
    );
    // Emitters draw in id order and later ones land over earlier ones where
    // both pass the depth test: a larger green emitter below the red one.
    let mut behind = dot(0.5);
    behind.id = "behind".to_owned();
    behind.start_color = Vec4::new(0.0, 1.0, 0.0, 1.0);
    behind.end_color = behind.start_color;
    behind.size = [2.0, 2.0];
    rig.tick(2, 0.25, &[dot(1.0), behind])?;
    let (two, _) = rig.render(ViewId::MAIN, 64, &[])?;
    // "behind" draws before "dot": red over green at the centre, green
    // outside the red disc.
    assert!(close(
        two.pixel(32, 32),
        [1.0, 0.0, 0.0, two.pixel(32, 32)[3]],
        0.01
    ));
    assert!(close(
        two.pixel(32 + 12, 32),
        [0.0, 1.0, 0.0, two.pixel(44, 32)[3]],
        0.01
    ));
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn targets_resize_and_the_emitter_lifetime_frees_and_restarts_pools() -> Result<()> {
    let mut rig = Rig::new()?;
    let (baseline, _) = rig.render(ViewId::MAIN, 64, &[])?;
    rig.tick(1, 0.25, &[dot(1.0)])?;
    let (small, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert!(close(
        small.pixel(32, 32),
        [1.0, 0.0, 0.0, small.pixel(32, 32)[3]],
        0.01
    ));
    // The same view at another size reallocates its targets; the pool is
    // untouched and the disc is centred (12 px per metre now).
    let (large, _) = rig.render(ViewId::MAIN, 96, &[])?;
    assert_eq!(large.size, [96, 96]);
    assert!(close(
        large.pixel(48, 48),
        [1.0, 0.0, 0.0, large.pixel(48, 48)[3]],
        0.01
    ));
    assert!(close(
        large.pixel(48 + 10, 48),
        [1.0, 0.0, 0.0, large.pixel(58, 48)[3]],
        0.01
    ));
    assert_eq!(rig.pipeline.particle_report().simulated_ticks, 1);
    let (back, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(back.pixels, small.pixels, "resizing back is lossless");

    // A changed capacity restarts the emitter with an empty pool.
    let mut bigger = dot(1.0);
    bigger.capacity = 8;
    bigger.spawn_rate = 0.0;
    rig.tick(2, 0.25, std::slice::from_ref(&bigger))?;
    let restarted = rig.pipeline.read_particles("dot")?.unwrap();
    assert_eq!(restarted.particles.len(), 8);
    assert_eq!(restarted.counters.alive, 0);
    assert_eq!(restarted.spawn_attempts, 0);
    assert_eq!(rig.pipeline.particle_report().emitters[0].ticks, 1);
    let (empty, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        empty.pixels, baseline.pixels,
        "an unspawned pool draws nothing"
    );

    // An emitter that leaves the set frees its pool and its report.
    rig.tick(3, 0.25, &[dot(1.0)])?;
    assert!(rig.pipeline.read_particles("dot")?.is_some());
    rig.tick(4, 0.25, &[])?;
    assert!(rig.pipeline.read_particles("dot")?.is_none());
    assert!(rig.pipeline.particle_report().emitters.is_empty());
    let (_, report) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        report.features.get(names::PARTICLES).unwrap().activity,
        Activity::Disabled
    );
    assert_eq!(rig.pipeline.particle_view_report(ViewId::MAIN), None);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn the_indirect_draw_count_is_the_live_count() -> Result<()> {
    let mut rig = Rig::new()?;
    // Capacities on both sides of a 64-slot block; the short lifetimes leave holes.
    let mut emitters: Vec<_> = [1, 63, 64, 65, 200]
        .into_iter()
        .map(|capacity| ParticleEmitter {
            capacity,
            spawn_rate: capacity as f32 * 3.0,
            ..fountain(&format!("e{capacity}"), capacity)
        })
        .collect();
    emitters[4].blend = ParticleBlend::Additive;
    let mut holes = false;
    for tick in 1..=20u64 {
        rig.tick(tick, 0.05, &emitters)?;
        for emitter in &emitters {
            let live = rig.checked_live_slots(&emitter.id);
            assert_eq!(
                rig.pipeline.read_particle_order(&emitter.id)?.unwrap(),
                live,
                "a tick lists live slots in slot order"
            );
            holes |= live.last().is_some_and(|last| *last as usize >= live.len());
        }
    }
    assert!(holes, "the run left dead slots between live ones");

    // Drawing sorts alpha emitters and leaves additive ones in slot order.
    rig.render(ViewId::MAIN, 64, &[])?;
    for emitter in &emitters {
        let live = rig.checked_live_slots(&emitter.id);
        if emitter.blend == ParticleBlend::Additive {
            let drawn = rig.pipeline.read_particle_order(&emitter.id)?.unwrap();
            assert_eq!(drawn, live);
        }
    }
    let view = rig.pipeline.particle_view_report(ViewId::MAIN).unwrap();
    let live: usize = emitters
        .iter()
        .map(|emitter| rig.checked_live_slots(&emitter.id).len())
        .sum();
    assert!(view.instances as usize >= live, "the CPU count is a bound");
    assert_eq!(rig.pipeline.read_particle_order("absent")?, None);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn a_full_pool_draws_every_slot_and_a_dead_one_draws_nothing() -> Result<()> {
    let mut rig = Rig::new()?;
    let (baseline, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let mut emitter = ParticleEmitter {
        capacity: MAX_PARTICLES_PER_EMITTER,
        spawn_rate: 1_000_000.0,
        lifetime: [0.3, 0.3],
        ..fountain("full", 11)
    };
    rig.tick(1, 0.25, std::slice::from_ref(&emitter))?;
    let live = rig.checked_live_slots("full");
    assert_eq!(live.len() as u32, MAX_PARTICLES_PER_EMITTER);
    let (full, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_ne!(full.pixels, baseline.pixels);
    assert_eq!(
        rig.checked_live_slots("full"),
        live,
        "sorting keeps them all"
    );

    // Everything dies; the slots were used, so the pass still runs.
    emitter.spawn_rate = 0.0;
    for tick in 2..=3u64 {
        rig.tick(tick, 0.25, std::slice::from_ref(&emitter))?;
    }
    assert!(rig.checked_live_slots("full").is_empty());
    let (dead, report) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        report.features.get(names::PARTICLES).unwrap().activity,
        Activity::Ran
    );
    assert_eq!(dead.pixels, baseline.pixels, "zero live particles");
    assert!(rig.checked_live_slots("full").is_empty());
    Ok(())
}

/// Asserts that `order` runs back to front along the axis of `view`.
#[track_caller]
fn assert_back_to_front(particles: &[GpuParticle], order: &[u32], view: &ViewData) {
    let view_from_world = view.view_from_world();
    let depth = |slot: u32| {
        let position = Vec3::from_array(particles[slot as usize].position);
        view_from_world.transform_point3(position).z
    };
    for pair in order.windows(2) {
        let (first, second) = (depth(pair[0]), depth(pair[1]));
        // The GPU may round a depth differently.
        assert!(first <= second + 1e-4, "{first} is drawn before {second}");
    }
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn alpha_particles_are_drawn_back_to_front_for_each_view() -> Result<()> {
    let mut rig = Rig::new()?;
    // More than one sort window, and not a power of two.
    let cloud = ParticleEmitter {
        capacity: 3000,
        spawn_rate: 12_000.0,
        lifetime: [5.0, 5.0],
        spawn_extent: 3.0,
        ..fountain("cloud", 8)
    };
    rig.tick(1, 0.25, std::slice::from_ref(&cloud))?;
    let pool = rig.pipeline.read_particles("cloud")?.unwrap();
    assert_eq!(pool.counters.alive, 3000);

    let top = top_view(ViewId::MAIN, 64);
    let mut side = top_view(ViewId(2), 64);
    side.world_from_view = Mat4::from_rotation_y(0.7) * Mat4::from_translation(Vec3::Z * 10.0);
    let mut orders = Vec::new();
    // The first view again at the end: an order never depends on the last one.
    for view in [&top, &side, &top] {
        rig.render_as(view, &[])?;
        let order = rig.pipeline.read_particle_order("cloud")?.unwrap();
        assert_eq!(rig.checked_live_slots("cloud").len(), 3000);
        assert_back_to_front(&pool.particles, &order, view);
        orders.push(order);
    }
    assert_eq!(orders[0], orders[2]);
    assert_ne!(orders[0], orders[1], "each view has its own order");
    assert_eq!(
        rig.pipeline.read_particles("cloud")?.unwrap(),
        pool,
        "sorting never touches the pool"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn a_nearer_particle_covers_a_farther_one_spawned_after_it() -> Result<()> {
    let mut rig = Rig::new()?;
    // Red at birth, blue at death; one opaque particle per tick, each below the
    // last, so slot order would draw the newest and farthest one on top.
    let mut falling = dot(3.0);
    falling.lifetime = [1.0, 1.0];
    falling.end_color = Vec4::new(0.0, 0.0, 1.0, 1.0);
    for tick in 1..=3u64 {
        falling.position.y = 4.0 - tick as f32;
        rig.tick(tick, 0.25, std::slice::from_ref(&falling))?;
    }
    let (image, _) = rig.render(ViewId::MAIN, 64, &[])?;
    assert_eq!(
        rig.pipeline.read_particle_order("dot")?.unwrap(),
        [2, 1, 0],
        "farthest first"
    );
    // Slot 0 is the nearest and half way through its life.
    let centre = image.pixel(32, 32);
    assert!(
        close(centre, [0.5, 0.0, 0.5, centre[3]], 0.01),
        "{centre:?}"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn an_origin_shift_moves_live_particles_exactly_once() -> Result<()> {
    let mut rig = Rig::new()?;
    let mut emitter = fountain("fountain", 42);
    let mut reference = ParticleReference::new(emitter.capacity);
    let start = [1.0e9, 0.0, -4096.0];
    for tick in 1..=6u64 {
        rig.tick_at(tick, 0.05, start, std::slice::from_ref(&emitter))?;
        reference.step(&emitter, 0.05);
    }
    // The first origin only names the frame the pools start in.
    assert_matches_reference(&rig.pipeline, "fountain", &reference, "before the shift");
    assert_eq!(rig.pipeline.particle_report().origin_shifts, 0);

    // The origin moves by (512, 0, -256): everything local moves the other way.
    let moved = [start[0] + 512.0, 0.0, start[2] - 256.0];
    let shift = Vec3::new(-512.0, 0.0, 256.0);
    emitter.position += shift;
    reference.translate(shift);
    for tick in 7..=9u64 {
        rig.tick_at(tick, 0.05, moved, std::slice::from_ref(&emitter))?;
        reference.step(&emitter, 0.05);
        assert_matches_reference(
            &rig.pipeline,
            "fountain",
            &reference,
            &format!("shifted, tick {tick}"),
        );
        assert_eq!(rig.pipeline.particle_report().origin_shifts, 1);
    }

    // A shift between ticks: feeding the last tick again moves the pools
    // without simulating, and only the first time.
    reference.translate(-shift);
    for _ in 0..2 {
        let repeat = rig.tick_at(9, 0.05, start, std::slice::from_ref(&emitter))?;
        assert!(!repeat.advanced);
        assert_matches_reference(&rig.pipeline, "fountain", &reference, "repeated tick");
    }
    let report = rig.pipeline.particle_report();
    assert_eq!((report.simulated_ticks, report.origin_shifts), (9, 2));
    rig.checked_live_slots("fountain");
    Ok(())
}

/// One particle released at rest at `position`, falling at 4 m/s^2.
fn dropped(id: &str, position: Vec3) -> ParticleEmitter {
    ParticleEmitter {
        id: id.to_owned(),
        position,
        gravity: Vec3::new(0.0, -4.0, 0.0),
        ..dot(0.0)
    }
}

/// Run `ticks` of 0.25 s; `emitters` stop spawning after the first one.
fn run_ticks(
    rig: &mut Rig,
    emitters: &mut [ParticleEmitter],
    ticks: std::ops::RangeInclusive<u64>,
) -> Result<ParticleTickReport> {
    let mut report = ParticleTickReport::default();
    for tick in ticks {
        report = rig.tick(tick, 0.25, emitters)?;
        for emitter in emitters.iter_mut() {
            emitter.spawn_rate = 0.0;
        }
    }
    Ok(report)
}

/// Slot 0 of emitter `id`: its position and velocity.
#[track_caller]
fn first_particle(rig: &Rig, id: &str) -> (Vec3, Vec3) {
    let particle = rig.pipeline.read_particles(id).unwrap().unwrap().particles[0];
    assert!(particle.is_alive());
    (particle.position.into(), particle.velocity.into())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn colliding_particles_rest_on_the_visible_floor() -> Result<()> {
    let mut rig = Rig::new()?;
    let resting = |id, position| ParticleEmitter {
        collision: Some(ParticleCollision {
            radius: 0.2,
            bounce: 0.0,
            friction: 0.0,
            thickness: 0.5,
        }),
        ..dropped(id, position)
    };
    let mut emitters = vec![
        resting("floor", Vec3::Y),
        // Outside the 8 m view, where no depth was rendered.
        resting("unseen", Vec3::new(10.0, 1.0, 0.0)),
        dropped("ghost", Vec3::new(-1.0, 1.0, 1.0)),
    ];
    let mut reference = ParticleReference::new(emitters[2].capacity);
    let report = run_ticks(&mut rig, &mut emitters, 1..=1)?;
    assert_eq!(report.depth_collisions, 0, "nothing was rendered yet");
    rig.render(ViewId::MAIN, 64, &[])?;
    let report = run_ticks(&mut rig, &mut emitters, 2..=10)?;
    assert_eq!(report.depth_collisions, 2);

    let (position, velocity) = first_particle(&rig, "floor");
    assert!(
        position.abs_diff_eq(Vec3::new(0.0, 0.2, 0.0), 1e-3),
        "{position}"
    );
    assert!(velocity.abs_diff_eq(Vec3::ZERO, 1e-3), "{velocity}");
    assert!(first_particle(&rig, "unseen").0.y < -5.0);

    // Without the setting the state is still the reference's.
    let mut ghost = ParticleEmitter {
        spawn_rate: 4.0,
        ..emitters[2].clone()
    };
    for _ in 1..=10 {
        reference.step(&ghost, 0.25);
        ghost.spawn_rate = 0.0;
    }
    assert_matches_reference(&rig.pipeline, "ghost", &reference, "no collision");

    // Closing the view takes its depth away.
    rig.pipeline.forget_view(ViewId::MAIN);
    let report = run_ticks(&mut rig, &mut emitters, 11..=16)?;
    assert_eq!(report.depth_collisions, 0);
    assert!(first_particle(&rig, "floor").0.y < 0.0);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn a_collision_bounces_slides_and_respects_the_surface_thickness() -> Result<()> {
    let mut rig = Rig::new()?;
    let bouncing = |id, position| ParticleEmitter {
        direction: Vec3::X,
        speed: [1.0, 1.0],
        collision: Some(ParticleCollision {
            radius: 0.2,
            bounce: 0.5,
            friction: 0.25,
            thickness: 0.5,
        }),
        ..dropped(id, position)
    };
    let mut emitters = vec![
        bouncing("above", Vec3::Y),
        // 3 m under the floor: behind the surface, not inside it.
        bouncing("below", Vec3::new(0.0, -3.0, 0.0)),
    ];
    run_ticks(&mut rig, &mut emitters, 1..=1)?;
    rig.render(ViewId::MAIN, 64, &[])?;
    // y = 1, 0.75, 0.25, then -0.5 with velocity (1, -3, 0): put back on the floor.
    run_ticks(&mut rig, &mut emitters, 2..=4)?;
    let (position, velocity) = first_particle(&rig, "above");
    assert!(
        position.abs_diff_eq(Vec3::new(0.75, 0.2, 0.0), 1e-3),
        "{position}"
    );
    assert!(
        velocity.abs_diff_eq(Vec3::new(0.75, 1.5, 0.0), 1e-3),
        "{velocity}"
    );
    let (position, velocity) = first_particle(&rig, "below");
    assert!(
        position.abs_diff_eq(Vec3::new(0.75, -4.5, 0.0), 1e-3),
        "{position}"
    );
    assert!(
        velocity.abs_diff_eq(Vec3::new(1.0, -3.0, 0.0), 1e-3),
        "{velocity}"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn collisions_use_the_depth_of_the_frame_before_an_origin_shift() -> Result<()> {
    let mut rig = Rig::new()?;
    let mut emitter = ParticleEmitter {
        collision: Some(ParticleCollision {
            radius: 0.2,
            bounce: 0.0,
            ..Default::default()
        }),
        ..dropped("dot", Vec3::Y)
    };
    rig.tick(1, 0.25, std::slice::from_ref(&emitter))?;
    rig.render(ViewId::MAIN, 64, &[])?;
    emitter.spawn_rate = 0.0;
    emitter.position = Vec3::new(-512.0, 1.0, 256.0);
    for tick in 2..=8u64 {
        let origin = [512.0, 0.0, -256.0];
        let report = rig.tick_at(tick, 0.25, origin, std::slice::from_ref(&emitter))?;
        assert_eq!(report.depth_collisions, 1);
    }
    let (position, _) = first_particle(&rig, "dot");
    let expected = Vec3::new(-512.0, 0.2, 256.0);
    assert!(position.abs_diff_eq(expected, 5e-3), "{position}");
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn soft_particles_fade_towards_the_surface_behind_them() -> Result<()> {
    let mut rig = Rig::new()?;
    let (baseline, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let soft = |id: &str, position| ParticleEmitter {
        id: id.to_owned(),
        position,
        size: [0.5, 0.5],
        soft_distance: 2.0,
        ..dot(0.0)
    };
    let hard = ParticleEmitter {
        soft_distance: 0.0,
        ..soft("hard", Vec3::new(0.0, 0.5, 2.0))
    };
    let mut glow = soft("glow", Vec3::new(0.0, 1.0, -2.0));
    glow.blend = ParticleBlend::Additive;
    let emitters = [
        soft("near", Vec3::new(-2.0, 0.5, 0.0)),
        soft("far", Vec3::new(2.0, 4.0, 0.0)),
        hard,
        glow,
    ];
    rig.tick(1, 0.25, &emitters)?;
    let (image, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let floor = baseline.pixel(32, 32);
    // 0.5 m of 2 m: a quarter of the red over the floor.
    let near = image.pixel(16, 32);
    let expected = [
        floor[0] * 0.75 + 0.25,
        floor[1] * 0.75,
        floor[2] * 0.75,
        near[3],
    ];
    assert!(
        close(near, expected, 0.01),
        "{near:?} instead of {expected:?}"
    );
    for (x, y, name) in [(48, 32, "beyond the distance"), (32, 48, "hard")] {
        let pixel = image.pixel(x, y);
        assert!(
            close(pixel, [1.0, 0.0, 0.0, pixel[3]], 0.01),
            "{name}: {pixel:?}"
        );
    }
    let glow = image.pixel(32, 16);
    let expected = [floor[0] + 0.5, floor[1], floor[2], glow[3]];
    assert!(close(glow, expected, 0.01), "additive: {glow:?}");

    // No surface behind: nothing to fade against.
    rig.render_as(&top_view(ViewId::MAIN, 64), &[])?;
    let sky = rig.pipeline.read_scene_hdr(ViewId::MAIN)?.pixel(16, 32);
    assert!(close(sky, [1.0, 0.0, 0.0, sky[3]], 0.01), "{sky:?}");
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn a_texture_covers_the_square_billboard_and_its_alpha_shapes_it() -> Result<()> {
    let mut rig = Rig::new()?;
    let (baseline, _) = rig.render(ViewId::MAIN, 64, &[])?;
    // One texel per pixel of the 16 px billboard: red left, green right, and the
    // lower half transparent.
    let pixels: Vec<u8> = (0..256)
        .flat_map(|i| {
            let (x, y) = (i % 16, i / 16);
            let alpha = if y < 8 { 255 } else { 0 };
            if x < 8 {
                [255, 0, 0, alpha]
            } else {
                [0, 255, 0, alpha]
            }
        })
        .collect();
    let gpu = &rig.gpu;
    let texture = GpuTexture::rgba8(&gpu.device, &gpu.queue, "sprite", [16; 2], &pixels)?;
    let sprite = ParticleEmitter {
        texture: Some(ParticleTexture(texture)),
        start_color: Vec4::new(0.5, 1.0, 1.0, 1.0),
        end_color: Vec4::new(0.5, 1.0, 1.0, 1.0),
        ..dot(1.0)
    };
    rig.tick(1, 0.25, &[sprite])?;
    let (image, _) = rig.render(ViewId::MAIN, 64, &[])?;
    // (25, 25) is a corner outside the disc of an untextured particle.
    for (x, y, colour) in [
        (28, 28, [0.5, 0.0, 0.0]),
        (25, 25, [0.5, 0.0, 0.0]),
        (36, 28, [0.0, 1.0, 0.0]),
    ] {
        let pixel = image.pixel(x, y);
        let expected = [colour[0], colour[1], colour[2], pixel[3]];
        assert!(close(pixel, expected, 0.01), "({x}, {y}): {pixel:?}");
    }
    for (x, y) in [(28, 36), (36, 36), (20, 28), (28, 20)] {
        assert_eq!(image.pixel(x, y), baseline.pixel(x, y), "({x}, {y})");
    }
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn lit_particles_are_shaded_by_the_lights_of_the_view() -> Result<()> {
    let mut rig = Rig::new()?;
    let ball = ParticleEmitter {
        lit: true,
        start_color: Vec4::ONE,
        end_color: Vec4::ONE,
        ..dot(1.0)
    };
    rig.tick(1, 0.25, &[ball])?;
    let (dark, _) = rig.render(ViewId::MAIN, 64, &[])?;
    let centre = dark.pixel(32, 32);
    assert!(
        close(centre, [0.0, 0.0, 0.0, centre[3]], 0.01),
        "no light and no ambient: {centre:?}"
    );

    // White light straight down, pi lux: about 1 on a white surface facing up.
    let sun = Light::directional(Vec3::NEG_Y, Vec3::ONE, std::f32::consts::PI);
    let view = top_view(ViewId::MAIN, 64);
    let meshes = [unlit("floor", &rig.floor, Mat4::IDENTITY, [GREY; 3])];
    let output = target(&rig.gpu, 64);
    rig.pipeline.render_view(
        &SceneFrame {
            view: &view,
            meshes: &meshes,
            lights: &LightList { lights: vec![sun] },
            world: None,
        },
        &output,
        &mut NoHost,
    )?;
    let image = rig.pipeline.read_scene_hdr(ViewId::MAIN)?;
    let centre = image.pixel(32, 32);
    assert!(
        (0.8..1.2).contains(&centre[0]),
        "facing the light: {centre:?}"
    );
    let rim = image.pixel(38, 32);
    assert!(
        rim[0] > 0.1 && rim[0] < centre[0] * 0.8,
        "turned away from the light: {rim:?} against {centre:?}"
    );
    Ok(())
}
