//! Readback-validated GPU comparison of the built-in shadow stage.

use engine_render_pipeline::visibility::MeshVisibility;
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec3};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

const SEED: u64 = 73;
const STEPS: usize = 9;

struct Hall {
    block: Arc<GpuMesh>,
    alternate: Arc<GpuMesh>,
    ids: Vec<String>,
    target: OutputTarget,
}

fn block(gpu: &GpuContext, width: f32) -> BoxResult<Arc<GpuMesh>> {
    let mut vertices = Vec::new();
    for (a, b) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
        for side in [1.0, -1.0] {
            let normal = a.cross(b) * side;
            let b = b * side;
            for corner in [-a - b, a - b, a + b, -a - b, a + b, -a + b] {
                let position = (normal + corner) * Vec3::new(width, 1.0, width);
                vertices.push(EngineVertex {
                    position: position.to_array(),
                    uv: [0.0; 2],
                    color: [1.0; 4],
                    normal: normal.to_array(),
                });
            }
        }
    }
    Ok(GpuMesh::from_engine_vertices(
        &gpu.device,
        "hall",
        &vertices,
        &[],
    )?)
}

impl Hall {
    fn new(gpu: &GpuContext, full: bool) -> BoxResult<Self> {
        let size = if full { [1280, 720] } else { [160, 90] };
        let count = if full { 512 } else { 32 };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hall output"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Ok(Self {
            block: block(gpu, 1.0)?,
            alternate: block(gpu, 0.6)?,
            ids: (0..=count).map(|i| format!("block-{i:04}")).collect(),
            target: OutputTarget {
                view: texture.create_view(&Default::default()),
                format,
                size,
                viewport: Viewport::full(size),
            },
        })
    }

    fn meshes(&self, moved: bool) -> Vec<SceneMesh<'_>> {
        self.ids
            .iter()
            .enumerate()
            .map(|(i, id)| SceneMesh {
                id,
                mesh: self.block.clone(),
                world_from_local: model(i, moved),
                shader: None,
                params: MaterialParams::default(),
                base_color: None,
                metallic_roughness: None,
                normal_map: None,
                lightmap: None,
            })
            .collect()
    }

    fn render(&self, pipeline: &mut ScenePipeline, step: usize) -> BoxResult<HdrImage> {
        self.render_meshes(pipeline, step, &self.meshes(step >= 2))
    }

    fn render_meshes(
        &self,
        pipeline: &mut ScenePipeline,
        step: usize,
        meshes: &[SceneMesh<'_>],
    ) -> BoxResult<HdrImage> {
        let size = self.target.size;
        let eye = Vec3::new(0.0, 4.0, if step >= 5 { -12.0 } else { 10.0 });
        let aim = eye + Vec3::new(0.0, -3.0, -12.0);
        let camera = glam::camera::rh::view::look_at_mat4(eye, aim, Vec3::Y).inverse();
        let projection = glam::camera::rh::proj::directx::perspective(1.0, 16.0 / 9.0, 0.1, 100.0);
        let view = ViewData::new(ViewId::MAIN, camera, projection, size, size)?;
        let mut input = vec![
            MeshVisibility {
                bounds: Some(([-1.0; 3], [1.0; 3])),
                shadow_mesh: None,
                occluder: false,
            };
            meshes.len()
        ];
        if step == 7 {
            // After the camera crosses the cascades it looks down -Z from
            // z = -12. Pillar 15 is at z = -24 and shadows the visible floor.
            input[15].shadow_mesh = Some(self.alternate.clone());
        }
        let frame = SceneFrame {
            view: &view,
            meshes,
            lights: &lights(step >= 3),
            world: None,
        };
        pipeline.set_shadow_atlas(ShadowAtlasConfig {
            page_size: if step >= 4 { 1024 } else { 512 },
            max_pages: 4,
        })?;
        let metadata = (step != 8).then_some(input.as_slice());
        pipeline.render_view_with_visibility(&frame, &self.target, &mut NoHost, metadata)?;
        Ok(pipeline.read_scene_hdr(view.id)?)
    }
}

fn model(index: usize, moved: bool) -> Mat4 {
    if index == 0 {
        return Mat4::from_translation(Vec3::new(0.0, -0.2, -30.0))
            * Mat4::from_scale(Vec3::new(25.0, 0.2, 50.0));
    }
    let row = (index - 1) / 2;
    let x = if index.is_multiple_of(2) { 3.0 } else { -3.0 };
    let x = if index == 1 && moved { 0.0 } else { x };
    let z = 4.0 - (row % 32) as f32 * 4.0;
    let height = 1.0 + ((index as u64 * SEED) % 11) as f32 * 0.1;
    let position = Vec3::new(x * (1 + row / 32) as f32, height, z);
    Mat4::from_translation(position) * Mat4::from_scale(Vec3::new(0.5, height, 0.5))
}

fn lights(changed: bool) -> LightList {
    let shadow = ShadowSettings {
        resolution: 256,
        cascades: CascadeSettings {
            count: 3,
            max_distance: 48.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let sun = Vec3::new(if changed { -0.5 } else { 0.5 }, -1.0, 0.2);
    let lamp = Light::point(Vec3::new(0.0, 4.0, -16.0), Vec3::ONE, 18.0, 18.0);
    LightList {
        lights: vec![
            Light::directional(sun.normalize(), Vec3::ONE, 3.0).with_shadow(shadow),
            lamp.with_shadow(shadow),
        ],
    }
}

fn gpu() -> BoxResult<GpuContext> {
    let mut options = WgpuOptions::default();
    options
        .requirements
        .request(DeviceFeatureRequest::new("hall").prefer(
            wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
        ))?;
    Ok(GpuContext::headless_with_options(&options)?)
}

fn sample(hall: &Hall, pipeline: &mut ScenePipeline, step: usize) -> BoxResult<Sample> {
    let image = hall.render(pipeline, step)?;
    let mut hash = DefaultHasher::new();
    for pixel in image.pixels {
        pixel.map(f32::to_bits).hash(&mut hash);
    }
    let stats = pipeline.shadow_stats(ViewId::MAIN).ok_or("missing stats")?;
    let draws: usize = stats.tiles.iter().map(|tile| tile.draw_calls).sum();
    Ok(Sample {
        state: hash.finish(),
        work: Some(draws as u64),
        gpu_ns: pipeline.take_shadow_gpu_ns(ViewId::MAIN)?,
        ..Sample::default()
    })
}

fn main() -> BoxResult<()> {
    let full = std::env::args().any(|arg| arg == "--full");
    let gpu = gpu()?;
    let info = gpu.adapter.get_info();
    let hall = Hall::new(&gpu, full)?;
    let mut conditions = Conditions::new(
        &format!("shadow hall, {} blocks", hall.ids.len()),
        SEED,
        hall.target.size,
        "static, move pillar, sun, repack, cross cascades, shadow LOD, fallback",
    );
    conditions.device = Some(info.name);
    conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
    let frames = STEPS * if full { 20 } else { 1 };
    let diagnostics = std::cell::RefCell::new(Vec::new());
    let report = compare(conditions, frames, |variant| {
        let diagnostics = &diagnostics;
        let mut pipeline = ScenePipeline::new(gpu.clone()).expect("create pipeline");
        pipeline.set_shadow_culling(variant == Variant::Candidate);
        pipeline.set_shadow_timing(true);
        let hall = &hall;
        move |frame| {
            let step = frame % STEPS;
            let sample = sample(hall, &mut pipeline, step).expect("render hall");
            let stats = pipeline.shadow_stats(ViewId::MAIN).expect("shadow stats");
            let counts: Vec<_> = stats
                .tiles
                .iter()
                .map(|t| [t.draw_calls, t.instances])
                .collect();
            diagnostics
                .borrow_mut()
                .push((variant, frame, stats.reused, counts));
            sample
        }
    })?;
    gpu.check_errors()?;
    for (variant, frame, hit, tiles) in diagnostics.into_inner() {
        eprintln!(
            "{{\"variant\":\"{variant:?}\",\"frame\":{frame},\"hit\":{hit},\"tiles\":{tiles:?}}}"
        );
    }
    println!("{}", report.json()?);
    Ok(())
}

#[test]
#[ignore = "requires a graphics adapter"]
fn opposite_cast_flags_match_singleton_draws_in_both_orders() -> BoxResult<()> {
    let gpu = gpu()?;
    let hall = Hall::new(&gpu, false)?;
    let mut reference = ScenePipeline::new(gpu.clone())?;
    reference.set_mesh_batching(false);
    let mut candidate = ScenePipeline::new(gpu.clone())?;
    candidate.set_mesh_batching(true);
    let mut meshes = hall.meshes(false);
    meshes.truncate(2);
    for first_casts in [false, true] {
        meshes[0].params.cast_shadows = first_casts;
        meshes[1].params.cast_shadows = !first_casts;
        let expected = hall.render_meshes(&mut reference, 0, &meshes)?;
        let actual = hall.render_meshes(&mut candidate, 0, &meshes)?;
        assert_eq!(actual.pixels, expected.pixels);
        let single = reference.shadow_stats(ViewId::MAIN).unwrap();
        let grouped = candidate.shadow_stats(ViewId::MAIN).unwrap();
        assert_eq!(single.tiles.len(), 9);
        assert!(single.tiles.iter().all(|tile| tile.instances == 1));
        assert_eq!(grouped.tiles, single.tiles);
    }
    gpu.check_errors()?;
    Ok(())
}

#[test]
#[ignore = "requires a graphics adapter"]
fn hall_matches_reference_through_invalidation_and_fallback() -> BoxResult<()> {
    let gpu = gpu()?;
    let hall = Hall::new(&gpu, false)?;
    let mut reference = ScenePipeline::new(gpu.clone())?;
    let mut candidate = ScenePipeline::new(gpu.clone())?;
    candidate.set_shadow_culling(true);
    candidate.set_incremental_uploads(true);
    let timed = candidate.set_shadow_timing(true);
    let mut previous = Vec::new();
    for step in 0..STEPS {
        let image = hall.render(&mut reference, step)?;
        let result = hall.render(&mut candidate, step)?;
        assert_eq!(image.pixels, result.pixels, "step {step}");
        if matches!(step, 2 | 3 | 5 | 7) {
            assert_ne!(image.pixels, previous, "fixture did not change at {step}");
        }
        previous = image.pixels;
        let baseline = reference.shadow_stats(ViewId::MAIN).unwrap();
        let stats = candidate.shadow_stats(ViewId::MAIN).unwrap();
        assert_eq!(baseline.tiles.len(), 9);
        assert!(!baseline.reused);
        assert_eq!(stats.reused, matches!(step, 1 | 6));
        if step == 1 {
            assert_eq!(candidate.instance_uploads(ViewId::MAIN).unwrap().bytes, 0);
        }
        assert_eq!(stats.fallback.is_some(), step == 8);
        assert_eq!(stats.tiles.len(), baseline.tiles.len());
        if stats.reused {
            assert!(stats.tiles.iter().all(|tile| *tile == DrawStats::default()));
        } else if step == 8 {
            assert_eq!(stats.tiles, baseline.tiles);
        } else {
            let mut culled = false;
            for (tile, all) in stats.tiles.iter().zip(&baseline.tiles) {
                assert!(tile.instances <= all.instances);
                culled |= tile.instances < all.instances;
            }
            assert!(culled, "no rejection at step {step}");
        }
        assert_eq!(candidate.take_shadow_gpu_ns(ViewId::MAIN)?.is_some(), timed);
        assert_eq!(candidate.take_shadow_gpu_ns(ViewId::MAIN)?, None);
    }
    gpu.check_errors()?;
    Ok(())
}

#[cfg(test)]
struct AbortOnce {
    armed: bool,
}

#[cfg(test)]
impl PipelineFeature for AbortOnce {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.abort_after_shadow", Stage::Prepass)
    }

    fn encode(&mut self, _ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        if std::mem::take(&mut self.armed) {
            return Err("intentional pre-submit abort".into());
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires a graphics adapter"]
fn discarded_shadow_commands_cannot_seed_the_retry() -> BoxResult<()> {
    let gpu = gpu()?;
    let hall = Hall::new(&gpu, false)?;
    let mut reference = ScenePipeline::new(gpu.clone())?;
    let moved = hall.render(&mut reference, 2)?;
    let mut candidate = ScenePipeline::new(gpu.clone())?;
    candidate.set_shadow_culling(true);
    hall.render(&mut candidate, 0)?;
    let still = hall.render(&mut candidate, 1)?;
    assert_ne!(still.pixels, moved.pixels);
    let committed = candidate.shadow_stats(ViewId::MAIN).unwrap().clone();
    assert!(committed.reused);

    candidate.register(AbortOnce { armed: true })?;
    let Err(error) = hall.render(&mut candidate, 2) else {
        panic!("expected the prepass to abort before submission");
    };
    assert!(error.to_string().contains("test.abort_after_shadow"));
    assert_eq!(candidate.shadow_stats(ViewId::MAIN), Some(&committed));

    let retry = hall.render(&mut candidate, 2)?;
    assert_eq!(retry.pixels, moved.pixels);
    let stats = candidate.shadow_stats(ViewId::MAIN).unwrap();
    assert!(!stats.reused);
    assert!(stats.tiles.iter().any(|tile| tile.draw_calls > 0));
    hall.render(&mut candidate, 2)?;
    assert!(candidate.shadow_stats(ViewId::MAIN).unwrap().reused);
    gpu.check_errors()?;
    Ok(())
}
