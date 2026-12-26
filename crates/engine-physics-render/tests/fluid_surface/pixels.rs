use super::*;
use engine_physics_render::caustics::{Caustics, Mode};
use engine_physics_render::{FluidFeature, FluidSurface, FluidSurfaceSink};
use std::sync::Mutex;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Option<[wgpu::Texture; 4]>>>);

impl FluidSurfaceSink for Capture {
    fn requests(&self, view: &ViewData) -> bool {
        view.id == ViewId::MAIN
    }

    fn consume(
        &mut self,
        ctx: &mut FeatureContext<'_>,
        surface: std::result::Result<&FluidSurface, &'static str>,
    ) -> BoxResult<()> {
        let surface = surface?;
        *self.0.lock().unwrap() = Some([
            surface.depth.texture.clone(),
            surface.thickness.texture.clone(),
            surface.normal.texture.clone(),
            ctx.depth()?.texture.clone(),
        ]);
        Ok(())
    }
}

impl Capture {
    fn read(&self, gpu: &GpuContext) -> [Vec<u8>; 4] {
        self.0.lock().unwrap().take().unwrap().map(|texture| {
            engine_render_wgpu::read_texture_rgba(gpu, &texture, SIZE[0], SIZE[1]).unwrap()
        })
    }
}

fn capturing_scene() -> Result<(Scene, Capture)> {
    let gpu = gpu()?;
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let status = PhysicsRenderStatusHandle::default();
    let capture = Capture::default();
    let feature = FluidFeature::new(Default::default(), status.clone());
    pipeline.register(feature.with_surface(capture.clone()))?;
    let scene = Scene {
        gpu,
        pipeline,
        status,
        world: World::new(),
    };
    Ok((scene, capture))
}

fn pool_floor(gpu: &GpuContext, tiles: &[u8]) -> wgpu::Texture {
    let floor = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("caustics receiver"),
        size: wgpu::Extent3d {
            width: SIZE[0],
            height: SIZE[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        floor.as_image_copy(),
        tiles,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SIZE[0] * 4),
            rows_per_image: Some(SIZE[1]),
        },
        floor.size(),
    );
    floor
}

#[test]
#[ignore = "requires a native GPU adapter with fluid surface attachments and compute"]
fn caustics_follow_live_particle_coverage() -> BoxResult<()> {
    let gpu = gpu()?;
    let tiles = [100, 100, 100, 255].repeat((SIZE[0] * SIZE[1]) as usize);
    let floor = pool_floor(&gpu, &tiles);
    let sink = Caustics::new(&gpu.device, &floor, Mode::Full)?;
    let output = sink.output().clone();
    let fallback = sink.fallback();
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let status = PhysicsRenderStatusHandle::default();
    let feature = FluidFeature::new(Default::default(), status.clone());
    pipeline.register(feature.with_surface(sink))?;
    let mut scene = Scene {
        gpu,
        pipeline,
        status,
        world: World::new(),
    };
    let read = |scene: &Scene| {
        let [width, height] = SIZE;
        engine_render_wgpu::read_texture_rgba(&scene.gpu, &output, width, height)
    };
    let center = Vec3::new(0.0, 0.0, -2.0);
    scene.set_extract(fluid_extract(vec![center], 0.25));
    scene.render(&[], &LightList::default())?;
    assert_eq!(fallback.get(), None);
    let lit = read(&scene)?;
    assert!(pixel(&lit, 32, 32)[0] > 100);
    assert_eq!(pixel(&lit, 32, 3), pixel(&tiles, 32, 3));

    let wall = occluder(&scene.gpu, [-0.5, -0.5], [0.5, 0.5], -1.0);
    scene.render(&[wall], &LightList::default())?;
    assert_eq!(read(&scene)?, tiles);
    scene.render(&[], &LightList::default())?;
    assert_eq!(read(&scene)?, lit);
    scene.world.remove_resource::<PhysicsRenderExtract>();
    scene.render(&[], &LightList::default())?;
    assert_eq!(read(&scene)?, tiles);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn surface_depth_matches_scene_across_near_and_eye_planes() -> Result<()> {
    let (mut scene, capture) = capturing_scene()?;
    let center = Vec3::new(0.0, 0.0, -0.15);
    scene.set_extract(fluid_extract(vec![center], 0.1));
    scene.render(&[], &LightList::default())?;
    let [front, _, mask, depth] = capture.read(&scene.gpu);
    assert_eq!(pixel(&mask, 32, 32)[3], 255);
    assert_eq!(f32::from_le_bytes(pixel(&front, 32, 32)), 0.0);
    for y in 0..SIZE[1] {
        for x in 0..SIZE[0] {
            if pixel(&mask, x, y)[3] == 0 {
                continue;
            }
            let z = f32::from_le_bytes(pixel(&front, x, y));
            assert!((0.0..=1.0).contains(&z));
            assert_eq!(z, f32::from_le_bytes(pixel(&depth, x, y)));
        }
    }

    let mut crossing = fluid_extract(vec![center], 0.2);
    crossing.revisions.fluid = 2;
    scene.set_extract(crossing);
    scene.render(&[], &LightList::default())?;
    let [_, _, mask, depth] = capture.read(&scene.gpu);
    assert_eq!(pixel(&mask, 32, 32)[3], 0);
    assert_eq!(f32::from_le_bytes(pixel(&depth, 32, 32)), 1.0);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn moving_surface_respects_depth_and_clears_dry_pixels() -> Result<()> {
    let (mut scene, capture) = capturing_scene()?;
    let near = Vec3::new(0.0, 0.0, -2.0);
    let far = Vec3::new(0.0, 0.0, -4.0);
    let pool: Vec<_> = (-4..=4)
        .map(|i| far + Vec3::X * i as f32 * 0.3)
        .chain([near])
        .collect();
    scene.set_extract(fluid_extract(pool, 0.25));
    let mut other = view();
    other.id = ViewId(2);
    let target = offscreen(&scene.gpu);
    scene.pipeline.render_view(
        &SceneFrame {
            view: &other,
            meshes: &[],
            lights: &LightList::default(),
            world: Some(&scene.world),
        },
        &target.target,
        &mut NoHost,
    )?;
    assert!(capture.0.lock().unwrap().is_none());
    let wall = occluder(&scene.gpu, [-1.0, -0.5], [-0.2, 0.5], -1.0);
    scene.render(&[wall], &LightList::default())?;
    let [depth, thickness, normal, _] = capture.read(&scene.gpu);
    let front = |x| f32::from_le_bytes(pixel(&depth, x, 32));
    assert!(front(32) > 0.0 && front(32) < front(42));
    assert!((f32::from_le_bytes(pixel(&thickness, 32, 32)) - 0.5).abs() < 0.02);
    let [_, _, z, coverage] = pixel(&normal, 32, 32);
    assert!(z > 248 && coverage == 255);
    for image in [&depth, &thickness, &normal] {
        assert_eq!(pixel(image, 17, 32), [0; 4]);
        assert_eq!(pixel(image, 32, 3), [0; 4]);
    }
    let mut moved = fluid_extract(vec![near + Vec3::Y * 0.6], 0.25);
    moved.revisions.fluid = 2;
    scene.set_extract(moved);
    scene.render(&[], &LightList::default())?;
    let [_, _, mask, _] = capture.read(&scene.gpu);
    assert_eq!(pixel(&mask, 32, 32), [0; 4]);
    assert_eq!(pixel(&mask, 32, 15)[3], 255);
    scene.world.remove_resource::<PhysicsRenderExtract>();
    scene.render(&[], &LightList::default())?;
    let images = capture.read(&scene.gpu);
    assert!(images[..3].iter().flatten().all(|&v| v == 0));
    Ok(())
}
