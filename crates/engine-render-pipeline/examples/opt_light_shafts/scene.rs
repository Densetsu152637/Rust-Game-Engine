use super::timer::Timer;
use engine_render_pipeline::fog::{self, FogControls, FogFrame, FogSettings, ShaftBudget};
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Vec3};

const VIEW: ViewId = ViewId(1);
pub(super) const SEED: u64 = 37;

fn lights() -> LightList {
    let sun = Light::directional(Vec3::NEG_X, Vec3::Y, 4.0).with_shadow(ShadowSettings::default());
    let spot = |x, color| {
        let from = Vec3::new(x, 0.0, -9.0);
        let axis = Vec3::new(0.0, 0.0, -18.0) - from;
        Light::spot(from, axis, color, 900.0, 30.0, 0.12, 0.24)
    };
    let mut lights = vec![sun, spot(-5.0, Vec3::X), spot(5.0, Vec3::Z)];
    for i in 0..12 {
        let angle = (i as f32 + SEED as f32) * 0.52;
        let pos = Vec3::new(angle.cos() * 9.0, angle.sin() * 9.0, -22.0);
        lights.push(Light::point(pos, Vec3::ONE, 0.25, 24.0));
    }
    LightList { lights }
}

fn shutter(device: &wgpu::Device) -> BoxResult<SceneMesh<'static>> {
    let corners = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]];
    let vertices = corners.map(|[x, y]| EngineVertex {
        position: [x, y, 0.0],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 0.0, 1.0],
    });
    let mesh = GpuMesh::from_engine_vertices(device, "shutter", &vertices, &[0, 1, 2, 0, 2, 3])?;
    Ok(SceneMesh {
        id: "shutter",
        mesh,
        world_from_local: Mat4::IDENTITY,
        shader: None,
        params: MaterialParams {
            unlit: true,
            tint: [0.0, 0.0, 0.0, 1.0],
            cast_shadows: true,
            ..Default::default()
        },
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    })
}

fn output(device: &wgpu::Device, size: [u32; 2]) -> OutputTarget {
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shaft replay"),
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
    OutputTarget {
        view: texture.create_view(&Default::default()),
        format,
        size,
        viewport: Viewport::full(size),
    }
}

pub(super) struct Scene {
    pub gpu: GpuContext,
    pub size: [u32; 2],
    pub timer: Option<Timer>,
    pub clusters: bool,
    pipeline: ScenePipeline,
    controls: FogControls,
    target: OutputTarget,
    lights: LightList,
    shutter: SceneMesh<'static>,
}

impl Scene {
    pub fn new(size: [u32; 2]) -> BoxResult<Self> {
        let request = DeviceFeatureRequest::new("shaft replay");
        let timing = request.prefer(wgpu::Features::TIMESTAMP_QUERY);
        let options = WgpuOptions {
            requirements: GpuRequirements::default().with(timing)?,
            ..Default::default()
        };
        let gpu = GpuContext::headless_with_options(&options)?;
        let mut pipeline = ScenePipeline::new(gpu.clone())?;
        let controls = FogControls::default();
        let mut registry = FeatureRegistry::default();
        let queries = fog::register_profiled_features(&mut registry, &controls, &gpu.device, VIEW)?;
        pipeline.add_features(registry)?;
        Ok(Self {
            timer: queries.map(|set| Timer::new(&gpu.device, set)),
            target: output(&gpu.device, size),
            shutter: shutter(&gpu.device)?,
            lights: lights(),
            clusters: true,
            gpu,
            size,
            pipeline,
            controls,
        })
    }

    pub fn reset(&mut self) {
        self.pipeline.forget_view(VIEW);
    }

    pub fn draw(&mut self, step: usize, budget: Option<ShaftBudget>) -> BoxResult<HdrImage> {
        let camera = Vec3::X * if step >= 3 { 3.0 } else { 0.0 };
        let projection = glam::camera::rh::proj::directx::perspective(
            1.0,
            self.size[0] as f32 / self.size[1] as f32,
            0.1,
            100.0,
        );
        let mut view = ViewData::new(
            VIEW,
            Mat4::from_translation(camera),
            projection,
            self.size,
            self.size,
        )?;
        view.features.set(fog::FOG_FEATURE, true);
        view.features.set(names::CLUSTERS, self.clusters);
        view.ambient = Vec3::ZERO;
        view.reset_history = step == 3 || step == 0;
        let settings = FogSettings {
            density: 0.035,
            height_falloff: 0.0,
            sky_distance: 45.0,
            albedo: [1.0; 3],
            anisotropy: 0.0,
            noise_seed: SEED as u32,
            froxels: Some(Default::default()),
            ..Default::default()
        };
        let frame = FogFrame::new(settings, camera.as_dvec3().to_array(), step as f64)?;
        if let Some(budget) = budget {
            self.controls.set_with_budget(VIEW, frame, vec![], budget)?;
        } else {
            self.controls.set(VIEW, Some(frame))?;
        }
        self.shutter.world_from_local = shutter_pose(step);
        self.pipeline.render_view(
            &SceneFrame {
                view: &view,
                meshes: std::slice::from_ref(&self.shutter),
                lights: &self.lights,
                world: None,
            },
            &self.target,
            &mut NoHost,
        )?;
        self.gpu.check_errors()?;
        Ok(self.pipeline.read_scene_hdr(VIEW)?)
    }
}

// Move across the sun path, close across the camera, then cut and reopen.
fn shutter_pose(step: usize) -> Mat4 {
    if step == 2 {
        return Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0))
            * Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0));
    }
    let y = [24.0, 0.0, 0.0, 24.0, 6.0, -6.0][step];
    Mat4::from_translation(Vec3::new(10.0, y, -19.0))
        * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2)
        * Mat4::from_scale(Vec3::new(10.0, 8.0, 1.0))
}

#[test]
fn fixture_has_crossed_spots_and_moves_the_caster() {
    let list = lights();
    list.validate().unwrap();
    assert!(list.lights[0].shadow.is_some());
    for light in &list.lights[1..3] {
        let delta = Vec3::new(0.0, 0.0, -18.0) - light.position;
        assert!(light.direction.dot(delta.normalize()) > 0.999);
    }
    assert_ne!(shutter_pose(0), shutter_pose(1));
    assert_eq!(shutter_pose(2).transform_point3(Vec3::ZERO).z, -3.0);
}
