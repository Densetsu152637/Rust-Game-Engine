use super::*;
use engine_physics_render::{FluidFeature, FluidSurface, FluidSurfaceSink};
use std::sync::Mutex;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Option<[wgpu::Texture; 3]>>>);

impl FluidSurfaceSink for Capture {
    fn requests(&self, view: &ViewData) -> bool {
        view.id == ViewId::MAIN
    }

    fn consume(
        &mut self,
        _: &mut FeatureContext<'_>,
        surface: std::result::Result<&FluidSurface, &'static str>,
    ) -> BoxResult<()> {
        let surface = surface?;
        *self.0.lock().unwrap() = Some([
            surface.depth.texture.clone(),
            surface.thickness.texture.clone(),
            surface.normal.texture.clone(),
        ]);
        Ok(())
    }
}

impl Capture {
    fn read(&self, gpu: &GpuContext) -> [Vec<u8>; 3] {
        self.0.lock().unwrap().take().unwrap().map(|texture| {
            engine_render_wgpu::read_texture_rgba(gpu, &texture, SIZE[0], SIZE[1]).unwrap()
        })
    }
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn moving_surface_respects_depth_and_clears_dry_pixels() -> Result<()> {
    let gpu = gpu()?;
    let mut pipeline = ScenePipeline::new(gpu.clone())?;
    let status = PhysicsRenderStatusHandle::default();
    let capture = Capture::default();
    let feature = FluidFeature::new(Default::default(), status.clone());
    pipeline.register(feature.with_surface(capture.clone()))?;
    let mut scene = Scene {
        gpu,
        pipeline,
        status,
        world: World::new(),
    };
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
    let [depth, thickness, normal] = capture.read(&scene.gpu);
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
    let [_, _, mask] = capture.read(&scene.gpu);
    assert_eq!(pixel(&mask, 32, 32), [0; 4]);
    assert_eq!(pixel(&mask, 32, 15)[3], 255);
    scene.world.remove_resource::<PhysicsRenderExtract>();
    scene.render(&[], &LightList::default())?;
    assert!(capture.read(&scene.gpu).iter().flatten().all(|&v| v == 0));
    Ok(())
}
