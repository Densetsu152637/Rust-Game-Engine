//! Real-adapter readbacks of `engine.atmosphere` and `engine.atmosphere.aerial`.
//! The baked tables are read back and compared texel by texel with the CPU
//! ones ([`SkyModel`]). Sky pixels are compared with the CPU reference, which
//! integrates every ray over the same tables in `f64` (no sky-view table);
//! aerial perspective uses an opaque wall at a chosen view distance, and engine
//! meshes for blended surfaces and sky light. Run:
//! `cargo test -p engine-render-pipeline --test gpu_atmosphere -- --ignored --test-threads=1 --nocapture`.

use engine_render_pipeline::BoxResult as Result;
use engine_render_pipeline::atmosphere::{
    ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_AERIAL_VOLUME_FEATURE, ATMOSPHERE_FEATURE,
    ATMOSPHERE_LIGHTING_FEATURE, AtmosphereControls, AtmosphereFrame, AtmosphereSettings,
    MULTI_SCATTERING_SIZE, SkyModel, TRANSMITTANCE_SIZE, aerial, register_features, sky_radiance,
    sunlight,
};
use engine_render_pipeline::indirect::{
    BrdfLut, DiffusePolynomial, EnvironmentData, EnvironmentLighting, GpuIndirectResources,
    IndirectScene, RadianceImage,
};
use engine_render_pipeline::*;
use engine_render_wgpu::WgpuOptions;
use glam::{DQuat, DVec3, EulerRot, Mat4, Quat, Vec3};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const FOV: f32 = 1.0;
const NEAR: f32 = 1.0;
const FAR: f32 = 2.0e5;
const SUN_LUX: f32 = 3.0;

type Wall = Arc<Mutex<Option<([f32; 3], f32)>>>;

const WALL_WGSL: &str = r#"
@group(0) @binding(0) var<uniform> wall: vec4<f32>;
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
struct Pixel { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }
@fragment fn fs_main() -> Pixel {
    var out: Pixel;
    out.color = vec4<f32>(wall.rgb, 1.0);
    out.depth = wall.w;
    return out;
}
"#;

/// Opaque stage producer: a fullscreen opaque wall at a fixed depth.
struct WallProducer {
    wall: Wall,
    layout: Option<wgpu::BindGroupLayout>,
    pipeline: Option<wgpu::RenderPipeline>,
}

impl PipelineFeature for WallProducer {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.wall", Stage::Opaque)
    }
    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> engine_render_pipeline::BoxResult<()> {
        let device = &setup.gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("test wall"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test wall"),
            source: wgpu::ShaderSource::Wgsl(WALL_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("test wall"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        self.pipeline = Some(
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("test wall"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: HDR_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            }),
        );
        self.layout = Some(layout);
        Ok(())
    }
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> engine_render_pipeline::BoxResult<()> {
        let Some(([r, g, b], depth)) = *self.wall.lock().unwrap() else {
            return Ok(());
        };
        let buffer = ctx.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test wall"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.gpu
            .queue
            .write_buffer(&buffer, 0, bytemuck::cast_slice(&[r, g, b, depth]));
        let bind = ctx
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("test wall"),
                layout: self.layout.as_ref().ok_or("wall layout")?,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
        let mut pass = ctx.scene_pass("test wall")?;
        pass.set_pipeline(self.pipeline.as_ref().ok_or("wall pipeline")?);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

thread_local! {
    /// The CPU tables of every settings value a test used.
    static MODELS: RefCell<Vec<(AtmosphereSettings, Rc<SkyModel>)>> =
        const { RefCell::new(Vec::new()) };
}

fn model_of(settings: AtmosphereSettings) -> Rc<SkyModel> {
    MODELS.with_borrow_mut(|models| {
        if let Some((_, model)) = models.iter().find(|(known, _)| *known == settings) {
            return model.clone();
        }
        let model = Rc::new(SkyModel::new(&settings));
        models.push((settings, model.clone()));
        model
    })
}

#[derive(Clone)]
struct Shot {
    id: ViewId,
    size: [u32; 2],
    altitude: f64,
    yaw: f32,
    pitch: f32,
    sun_elevation: f32,
    sun_azimuth: f32,
    lux: f32,
    settings: Option<AtmosphereSettings>,
    sky: bool,
    aerial: bool,
    sun: bool,
    ortho: bool,
    /// Sub-pixel projection jitter in render pixels (x right, y down).
    jitter: [f32; 2],
    /// Attenuate the light list's suns as the desktop host does.
    attenuated: bool,
    /// Elevation, azimuth (degrees) and lux of a second sun.
    second: Option<(f32, f32, f32)>,
    /// Let the atmosphere light surfaces (the default with the sky on).
    sky_light: bool,
    /// Give blended meshes aerial perspective (the default with it on).
    blend_air: bool,
}

impl Shot {
    fn new(id: u64) -> Self {
        Self {
            id: ViewId(id),
            size: [65, 37],
            altitude: 2.0,
            yaw: 0.0,
            pitch: 0.0,
            sun_elevation: 60.0,
            sun_azimuth: 0.0,
            lux: SUN_LUX,
            settings: Some(AtmosphereSettings::default()),
            sky: true,
            aerial: true,
            sun: true,
            ortho: false,
            jitter: [0.0; 2],
            attenuated: false,
            second: None,
            sky_light: true,
            blend_air: true,
        }
    }

    fn projection(&self) -> Mat4 {
        if self.ortho {
            let half_height = 5.0 * self.size[1] as f32 / self.size[0] as f32;
            return glam::camera::rh::proj::directx::orthographic(
                -5.0,
                5.0,
                -half_height,
                half_height,
                NEAR,
                100.0,
            );
        }
        glam::camera::rh::proj::directx::perspective(
            FOV,
            self.size[0] as f32 / self.size[1] as f32,
            NEAR,
            FAR,
        )
    }

    fn world_from_view(&self) -> Mat4 {
        Mat4::from_rotation_translation(
            Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0),
            Vec3::new(0.0, self.altitude as f32, 0.0),
        )
    }

    /// Unit vector toward the sun.
    fn sun(&self) -> [f64; 3] {
        let (e, a) = (
            f64::from(self.sun_elevation).to_radians(),
            f64::from(self.sun_azimuth).to_radians(),
        );
        [e.cos() * a.sin(), e.sin(), -e.cos() * a.cos()]
    }

    /// World direction of the centre of pixel (x, y), as the CPU reference sees it.
    fn dir(&self, x: u32, y: u32) -> [f64; 3] {
        let q = DQuat::from_euler(
            EulerRot::YXZ,
            f64::from(self.yaw),
            f64::from(self.pitch),
            0.0,
        );
        (q * self.local_dir(x, y)).to_array()
    }

    /// View-space unit direction of pixel (x, y). Jitter translates the
    /// rasterized image by `jitter` pixels, so the pixel shows the ray through
    /// the unjittered position `(x + 0.5 - jx, y + 0.5 - jy)`.
    fn local_dir(&self, x: u32, y: u32) -> DVec3 {
        let aspect = f64::from(self.size[0]) / f64::from(self.size[1]);
        let tan = (f64::from(FOV) * 0.5).tan();
        let px = f64::from(x) + 0.5 - f64::from(self.jitter[0]);
        let py = f64::from(y) + 0.5 - f64::from(self.jitter[1]);
        let nx = px / f64::from(self.size[0]) * 2.0 - 1.0;
        let ny = 1.0 - py / f64::from(self.size[1]) * 2.0;
        DVec3::new(nx * tan * aspect, ny * tan, -1.0).normalize()
    }

    /// Euclidean distance to a wall at view depth `z` along pixel (x, y)'s ray.
    fn wall_distance(&self, x: u32, y: u32, z: f32) -> f64 {
        f64::from(z) / -self.local_dir(x, y).z
    }

    /// The same shot with only its second sun.
    fn only_second(&self) -> Self {
        let (elevation, azimuth, lux) = self.second.expect("shot has a second sun");
        Self {
            sun_elevation: elevation,
            sun_azimuth: azimuth,
            lux,
            second: None,
            ..self.clone()
        }
    }

    /// The light list's entry of the (first) sun.
    fn light(&self) -> Light {
        let [x, y, z] = self.sun().map(|v| -v as f32);
        Light::directional(Vec3::new(x, y, z), Vec3::ONE, self.lux)
    }

    fn irradiance(&self) -> [f64; 3] {
        let i = f64::from(self.lux) * self.settings.map_or(1.0, |s| f64::from(s.intensity));
        [i; 3]
    }

    fn model(&self) -> Rc<SkyModel> {
        model_of(self.settings.expect("shot has settings"))
    }

    /// CPU reference radiance of a sky pixel.
    fn expected_sky(&self, x: u32, y: u32) -> [f64; 3] {
        let s = self.settings.expect("shot has settings");
        sky_radiance(
            &self.model(),
            self.altitude,
            self.dir(x, y),
            self.sun(),
            self.irradiance(),
            0.5 * f64::from(s.sun_angular_diameter),
        )
    }

    /// Depth value of a wall whose centre pixel is `distance` metres away.
    fn wall_depth(&self, distance: f32) -> f32 {
        let clip = self.projection() * glam::Vec4::new(0.0, 0.0, -distance, 1.0);
        clip.z / clip.w
    }
}

struct Rig {
    gpu: GpuContext,
    scene: ScenePipeline,
    controls: AtmosphereControls,
    wall: Wall,
    /// Engine quads drawn with [`Self::quad`].
    quads: Vec<(Mat4, MaterialParams)>,
    quad: Arc<GpuMesh>,
    atmosphere: bool,
}

impl Rig {
    fn new(atmosphere: bool) -> Result<Self> {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
        eprintln!("adapter: {}", gpu.adapter.get_info().name);
        let mut scene = ScenePipeline::new(gpu.clone())?;
        let controls = AtmosphereControls::default();
        let wall: Wall = Arc::new(Mutex::new(None));
        let mut registry = FeatureRegistry::default();
        registry.register(WallProducer {
            wall: wall.clone(),
            layout: None,
            pipeline: None,
        })?;
        if atmosphere {
            register_features(&mut registry, &controls)?;
        }
        scene.add_features(registry)?;
        let vertex = |x, y| EngineVertex {
            position: [x, y, 0.0],
            uv: [0.0; 2],
            color: [1.0; 4],
            normal: [0.0, 0.0, 1.0],
        };
        let quad = GpuMesh::from_engine_vertices(
            &gpu.device,
            "atmosphere test quad",
            &[
                vertex(-1.0, -1.0),
                vertex(1.0, -1.0),
                vertex(1.0, 1.0),
                vertex(-1.0, 1.0),
            ],
            &[0, 1, 2, 0, 2, 3],
        )?;
        Ok(Self {
            gpu,
            scene,
            controls,
            wall,
            quads: Vec::new(),
            quad,
            atmosphere,
        })
    }

    fn render(&mut self, shot: &Shot) -> Result<HdrImage> {
        self.render_at(shot, shot.altitude)
    }

    /// [`Self::render`] with the atmosphere at `altitude` instead of the camera's.
    fn render_at(&mut self, shot: &Shot, altitude: f64) -> Result<HdrImage> {
        let projection = shot.projection();
        let mut view = ViewData::new(
            shot.id,
            shot.world_from_view(),
            projection,
            shot.size,
            shot.size,
        )?;
        view.jitter = shot.jitter;
        let mut lights = LightList::default();
        if shot.sun {
            lights.lights.push(shot.light());
            if shot.second.is_some() {
                lights.lights.push(shot.only_second().light());
            }
        }
        if self.atmosphere {
            let mut frame = shot
                .settings
                .map(|s| AtmosphereFrame::new(s, altitude))
                .transpose()?;
            if let Some(frame) = frame.as_mut().filter(|_| shot.attenuated) {
                frame.attenuate_sun(&mut lights);
            }
            self.controls.set(shot.id, frame)?;
            view.features.set(ATMOSPHERE_FEATURE, shot.sky);
            view.features.set(ATMOSPHERE_AERIAL_FEATURE, shot.aerial);
            if !shot.sky_light {
                view.features.set(ATMOSPHERE_LIGHTING_FEATURE, false);
            }
            if !shot.blend_air {
                view.features.set(ATMOSPHERE_AERIAL_VOLUME_FEATURE, false);
            }
        }
        let ids: Vec<String> = (0..self.quads.len()).map(|i| format!("quad {i}")).collect();
        let meshes: Vec<_> = self
            .quads
            .iter()
            .zip(&ids)
            .map(|((world, params), id)| SceneMesh {
                id: id.as_str(),
                mesh: self.quad.clone(),
                world_from_local: *world,
                shader: None,
                params: *params,
                base_color: None,
                metallic_roughness: None,
                normal_map: None,
                lightmap: None,
            })
            .collect();
        let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("atmosphere test output"),
            size: wgpu::Extent3d {
                width: shot.size[0],
                height: shot.size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target = OutputTarget {
            view: texture.create_view(&Default::default()),
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            size: shot.size,
            viewport: Viewport::full(shot.size),
        };
        self.scene.render_view(
            &SceneFrame {
                view: &view,
                meshes: &meshes,
                lights: &lights,
                world: None,
            },
            &target,
            &mut NoHost,
        )?;
        self.gpu.check_errors()?;
        Ok(self.scene.read_scene_hdr(shot.id)?)
    }

    fn set_wall(&self, wall: Option<([f32; 3], f32)>) {
        *self.wall.lock().unwrap() = wall;
    }
}

fn rgb(p: [f32; 4]) -> [f64; 3] {
    [p[0], p[1], p[2]].map(f64::from)
}

fn luma(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn assert_close(actual: [f64; 3], expected: [f64; 3], relative: f64, what: &str) {
    for k in 0..3 {
        let tolerance = relative * expected[k].abs() + 2.0e-4;
        assert!(
            (actual[k] - expected[k]).abs() <= tolerance,
            "{what}: channel {k} {actual:?} vs reference {expected:?}"
        );
    }
}

/// True when `actual` is outside the `assert_close` tolerance of `expected`.
fn misses(actual: [f64; 3], expected: [f64; 3], relative: f64) -> bool {
    (0..3).any(|k| (actual[k] - expected[k]).abs() > relative * expected[k].abs() + 2.0e-4)
}

fn all_pixels(image: &HdrImage) -> impl Iterator<Item = [f32; 4]> + '_ {
    image.pixels.iter().copied()
}

#[test]
#[ignore = "requires a GPU adapter"]
fn sky_matches_the_cpu_reference_across_the_view() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(1);
    shot.pitch = 0.35;
    let image = rig.render(&shot)?;
    let [w, h] = shot.size;
    let mut compared = 0;
    for (x, y) in [
        (2, 2),
        (32, 2),
        (60, 5),
        (10, 18),
        (32, 18),
        (55, 30),
        (3, 35),
        (62, 34),
    ] {
        let actual = rgb(image.pixel(x, y));
        let expected = shot.expected_sky(x, y);
        assert!(
            luma(expected) > 1.0e-3,
            "reference pixel ({x},{y}) is lit: {expected:?}"
        );
        assert_close(
            actual,
            expected,
            0.04,
            &format!("pixel ({x},{y}) of {w}x{h}"),
        );
        compared += 1;
    }
    assert_eq!(compared, 8);
    assert!(all_pixels(&image).all(|p| p.iter().all(|v| v.is_finite())));
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn feature_off_or_unconfigured_is_identical_to_a_pipeline_without_it() -> Result<()> {
    let mut baseline_rig = Rig::new(false)?;
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(2);
    shot.sky = false;
    shot.aerial = false;
    baseline_rig.set_wall(Some(([0.4, 0.5, 0.6], 0.5)));
    rig.set_wall(Some(([0.4, 0.5, 0.6], 0.5)));
    let baseline = baseline_rig.render(&shot)?;
    // Settings present but both features disabled in the view.
    assert_eq!(
        rig.render(&shot)?.pixels,
        baseline.pixels,
        "disabled features"
    );
    // Features enabled but the view has no settings.
    shot.sky = true;
    shot.aerial = true;
    shot.settings = None;
    assert_eq!(rig.render(&shot)?.pixels, baseline.pixels, "no settings");
    // Enabled with settings but no directional light: nothing to scatter.
    shot.settings = Some(AtmosphereSettings::default());
    shot.sun = false;
    assert_eq!(rig.render(&shot)?.pixels, baseline.pixels, "no sun");
    // An empty sky really renders black, as before.
    baseline_rig.set_wall(None);
    let empty = baseline_rig.render(&Shot {
        sky: false,
        aerial: false,
        ..Shot::new(2)
    })?;
    assert!(all_pixels(&empty).all(|p| p[..3] == [0.0; 3]));
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn zenith_is_bluer_than_the_horizon_at_noon() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut up = Shot::new(3);
    up.sun_elevation = 75.0;
    up.pitch = 1.3;
    let zenith = rgb(rig.render(&up)?.pixel(32, 18));
    let mut level = up.clone();
    level.pitch = 0.0;
    let image = rig.render(&level)?;
    // The row just above the horizon (the camera looks along it).
    let horizon = rgb(image.pixel(32, 17));
    let blue = |c: [f64; 3]| c[2] / c[0];
    eprintln!("zenith {zenith:?} horizon {horizon:?}");
    assert!(
        blue(zenith) > 1.2 * blue(horizon),
        "zenith blue/red {} vs horizon {}",
        blue(zenith),
        blue(horizon)
    );
    assert_close(zenith, up.expected_sky(32, 18), 0.04, "zenith vs reference");
    assert_close(
        horizon,
        level.expected_sky(32, 17),
        0.04,
        "horizon vs reference",
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn low_sun_reddens_the_horizon_toward_the_sun() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut sunset = Shot::new(4);
    sunset.sun_elevation = 2.0;
    sunset.pitch = 0.05;
    let toward = rgb(rig.render(&sunset)?.pixel(32, 12));
    let mut away = sunset.clone();
    away.yaw = std::f32::consts::PI;
    let opposite = rgb(rig.render(&away)?.pixel(32, 12));
    let mut noon = sunset.clone();
    noon.sun_elevation = 70.0;
    let midday = rgb(rig.render(&noon)?.pixel(32, 12));
    let redness = |c: [f64; 3]| c[0] / c[2];
    eprintln!("sunset toward {toward:?} away {opposite:?} noon {midday:?}");
    assert!(redness(toward) > 2.0 * redness(midday));
    assert!(redness(toward) > redness(opposite));
    assert_close(
        toward,
        sunset.expected_sky(32, 12),
        0.05,
        "sunset vs reference",
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn sky_is_brighter_around_the_sun_and_the_disk_is_visible() -> Result<()> {
    let mut rig = Rig::new(true)?;
    // Sun 15 degrees above a level view: elevation shows near the top rows.
    let mut shot = Shot::new(5);
    shot.sun_elevation = 15.0;
    shot.pitch = 0.2;
    let image = rig.render(&shot)?;
    // Find the brightest pixel; it must be the sun disk, far above the sky.
    let (mut best, mut at) = (0.0, (0, 0));
    for y in 0..shot.size[1] {
        for x in 0..shot.size[0] {
            let l = luma(rgb(image.pixel(x, y)));
            if l > best {
                (best, at) = (l, (x, y));
            }
        }
    }
    let dir = shot.dir(at.0, at.1);
    let sun = shot.sun();
    let angle = (dir[0] * sun[0] + dir[1] * sun[1] + dir[2] * sun[2]).acos();
    eprintln!("brightest {best} at {at:?}, {angle} rad from the sun");
    assert!(angle < 0.03, "brightest pixel is at the sun");
    let sky_far_from_sun = luma(rgb(image.pixel(5, 30)));
    assert!(
        best > 200.0 * sky_far_from_sun,
        "disk {best} vs sky {sky_far_from_sun}"
    );
    assert!(
        best <= 60_000.0 && best.is_finite(),
        "disk radiance bounded: {best}"
    );
    // The Mie forward peak: sky next to the disk beats sky across the view.
    let next_to_sun = luma(shot.expected_sky(at.0, at.1.saturating_sub(5)));
    let across = luma(shot.expected_sky(5, 30));
    assert!(next_to_sun > 1.5 * across);
    assert_close(
        rgb(image.pixel(at.0, at.1.saturating_sub(5))),
        shot.expected_sky(at.0, at.1.saturating_sub(5)),
        0.06,
        "sky next to the sun",
    );
    // No disk when its diameter is zero.
    let mut hidden = shot.clone();
    hidden.settings = Some(AtmosphereSettings {
        sun_angular_diameter: 0.0,
        ..Default::default()
    });
    let image = rig.render(&hidden)?;
    let brightest = all_pixels(&image).map(|p| luma(rgb(p))).fold(0.0, f64::max);
    assert!(brightest < best * 0.01, "no disk: {brightest}");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn denser_media_and_albedo_change_the_sky_as_the_model_predicts() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut base = Shot::new(6);
    base.sun_elevation = 45.0;
    base.pitch = 0.9;
    let thin = rig.render(&base)?;
    let mut dense = base.clone();
    dense.settings = Some(AtmosphereSettings {
        rayleigh_scattering: [5.802e-6 * 3.0, 13.558e-6 * 3.0, 33.1e-6 * 3.0],
        ..Default::default()
    });
    let thick = rig.render(&dense)?;
    let (a, b) = (rgb(thin.pixel(32, 10)), rgb(thick.pixel(32, 10)));
    eprintln!("Rayleigh x1 {a:?}  x3 {b:?}");
    assert!(
        luma(b) > 1.4 * luma(a) && b[2] > a[2] && b[0] > 2.0 * a[0],
        "triple Rayleigh brightens the sky"
    );
    assert_close(
        b,
        dense.expected_sky(32, 10),
        0.04,
        "dense Rayleigh vs reference",
    );

    // Intensity scales linearly.
    let mut bright = base.clone();
    bright.settings = Some(AtmosphereSettings {
        intensity: 4.0,
        ..Default::default()
    });
    let c = rgb(rig.render(&bright)?.pixel(32, 10));
    for k in 0..3 {
        assert!(
            (c[k] / a[k] - 4.0).abs() < 0.05,
            "intensity x4: {c:?} vs {a:?}"
        );
    }

    // Ground albedo shows below the horizon only.
    let mut down = base.clone();
    down.pitch = -0.3;
    let dark_ground = rig.render(&Shot {
        settings: Some(AtmosphereSettings {
            ground_albedo: [0.0; 3],
            ..Default::default()
        }),
        ..down.clone()
    })?;
    let bright_ground = rig.render(&Shot {
        settings: Some(AtmosphereSettings {
            ground_albedo: [0.9; 3],
            ..Default::default()
        }),
        ..down.clone()
    })?;
    let (g0, g1) = (
        rgb(dark_ground.pixel(32, 30)),
        rgb(bright_ground.pixel(32, 30)),
    );
    eprintln!("ground albedo 0 {g0:?} 0.9 {g1:?}");
    assert!(luma(g1) > 3.0 * luma(g0));
    assert_close(
        g1,
        Shot {
            settings: Some(AtmosphereSettings {
                ground_albedo: [0.9; 3],
                ..Default::default()
            }),
            ..down
        }
        .expected_sky(32, 30),
        0.05,
        "lit planet vs reference",
    );
    // Above the horizon the ground shows only through the light it reflects into
    // the air, which the multiple scattering carries on: both skies match their
    // reference and the brighter ground gives the brighter sky.
    let above = |image: &HdrImage, albedo: f32| -> [f64; 3] {
        let mut shot = base.clone();
        shot.pitch = -0.3;
        shot.settings = Some(AtmosphereSettings {
            ground_albedo: [albedo; 3],
            ..Default::default()
        });
        let pixel = rgb(image.pixel(32, 2));
        assert_close(pixel, shot.expected_sky(32, 2), 0.04, "sky over the ground");
        pixel
    };
    let (dim, lit) = (above(&dark_ground, 0.0), above(&bright_ground, 0.9));
    assert!((0..3).all(|k| lit[k] > 1.2 * dim[k]), "{dim:?} vs {lit:?}");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn higher_camera_altitude_thins_the_sky() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut ground = Shot::new(7);
    ground.pitch = 1.0;
    ground.sun_elevation = 50.0;
    let mut high = ground.clone();
    high.altitude = 30_000.0;
    let (a, b) = (
        rgb(rig.render(&ground)?.pixel(32, 18)),
        rgb(rig.render(&high)?.pixel(32, 18)),
    );
    eprintln!("sea level {a:?} 30 km {b:?}");
    assert!(luma(b) < 0.5 * luma(a), "less air above 30 km");
    assert_close(b, high.expected_sky(32, 18), 0.05, "30 km vs reference");
    // From space the planet fills the lower view and the limb glows.
    let mut space = Shot::new(8);
    space.altitude = 400_000.0;
    space.pitch = -std::f32::consts::FRAC_PI_2;
    space.sun_elevation = 60.0;
    let image = rig.render(&space)?;
    assert!(all_pixels(&image).all(|p| p.iter().all(|v| v.is_finite())));
    let center = rgb(image.pixel(32, 18));
    assert!(
        luma(center) > 0.01,
        "sunlit planet seen from orbit: {center:?}"
    );
    assert_close(
        center,
        space.expected_sky(32, 18),
        0.06,
        "orbit vs reference",
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn aerial_perspective_tints_far_geometry_more_than_near_geometry() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(9);
    shot.sun_elevation = 45.0;
    shot.sun_azimuth = 90.0;
    let wall = [0.2, 0.2, 0.2];
    let centre = (32, 18);
    let sky_here = {
        rig.set_wall(None);
        rgb(rig.render(&shot)?.pixel(centre.0, centre.1))
    };
    let mut tint = Vec::new();
    for distance in [300.0f32, 3_000.0, 30_000.0] {
        rig.set_wall(Some((wall, shot.wall_depth(distance))));
        let pixel = rgb(rig.render(&shot)?.pixel(centre.0, centre.1));
        let (inscatter, transmittance) = aerial(
            &shot.model(),
            shot.altitude,
            shot.dir(centre.0, centre.1),
            shot.sun(),
            shot.irradiance(),
            f64::from(distance),
        );
        let expected: [f64; 3] =
            std::array::from_fn(|k| f64::from(wall[k]) * transmittance[k] + inscatter[k]);
        eprintln!("{distance} m: {pixel:?} reference {expected:?}");
        assert_close(pixel, expected, 0.05, &format!("wall at {distance} m"));
        // Distance from the sky colour in this direction: smaller = more tinted.
        let gap: f64 = (0..3).map(|k| (pixel[k] - sky_here[k]).abs()).sum();
        tint.push(gap);
    }
    assert!(
        tint[0] > tint[1] && tint[1] > tint[2],
        "geometry fades toward the sky with distance: {tint:?}"
    );
    // Identical object, same depth, aerial feature off: untouched.
    rig.set_wall(Some((wall, shot.wall_depth(30_000.0))));
    let mut off = shot.clone();
    off.aerial = false;
    let plain = rig.render(&off)?;
    assert_close(
        rgb(plain.pixel(centre.0, centre.1)),
        wall.map(f64::from),
        0.001,
        "aerial off keeps the wall",
    );
    // A zero scale disables aerial perspective as well.
    let mut zero = shot.clone();
    zero.settings = Some(AtmosphereSettings {
        aerial_perspective_scale: 0.0,
        ..Default::default()
    });
    assert_eq!(rig.render(&zero)?.pixels, plain.pixels);
    // A larger scale tints the same wall further.
    rig.set_wall(Some((wall, shot.wall_depth(300.0))));
    let near = rgb(rig.render(&shot)?.pixel(centre.0, centre.1));
    let mut exaggerated = shot.clone();
    exaggerated.settings = Some(AtmosphereSettings {
        aerial_perspective_scale: 50.0,
        ..Default::default()
    });
    let stretched = rgb(rig.render(&exaggerated)?.pixel(centre.0, centre.1));
    assert!(
        (0..3)
            .map(|k| (stretched[k] - sky_here[k]).abs())
            .sum::<f64>()
            < (0..3).map(|k| (near[k] - sky_here[k]).abs()).sum::<f64>()
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn sky_pixels_stay_sky_and_geometry_hides_the_sky() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let shot = Shot::new(10);
    rig.set_wall(Some(([0.3, 0.3, 0.3], shot.wall_depth(50.0))));
    let image = rig.render(&shot)?;
    // The wall covers every pixel: no sky anywhere, only (slight) aerial tint.
    for p in all_pixels(&image) {
        assert!(p[2] < 0.4 && p[0] > 0.25, "wall colour survives: {p:?}");
    }
    // Aerial perspective alone never paints the far-plane pixels.
    rig.set_wall(None);
    let mut aerial_only = shot.clone();
    aerial_only.sky = false;
    assert!(all_pixels(&rig.render(&aerial_only)?).all(|p| p[..3] == [0.0; 3]));
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn resize_two_views_and_forget_view() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut a = Shot::new(20);
    a.pitch = 0.4;
    let mut b = Shot::new(21);
    b.size = [41, 29];
    b.sun_elevation = 8.0;
    b.altitude = 500.0;
    let (ia, ib) = (rig.render(&a)?, rig.render(&b)?);
    assert_eq!((ia.size, ib.size), ([65, 37], [41, 29]));
    assert_close(
        rgb(ia.pixel(20, 12)),
        a.expected_sky(20, 12),
        0.04,
        "view A",
    );
    assert_close(
        rgb(ib.pixel(20, 14)),
        b.expected_sky(20, 14),
        0.05,
        "view B",
    );
    // Interleaved frames keep their settings apart.
    assert_eq!(rig.render(&a)?.pixels, ia.pixels);
    assert_eq!(rig.controls.view_count(), 2);

    // Resize view A.
    a.size = [97, 53];
    let resized = rig.render(&a)?;
    assert_eq!(resized.size, [97, 53]);
    assert_close(
        rgb(resized.pixel(48, 20)),
        a.expected_sky(48, 20),
        0.04,
        "resized A",
    );
    assert_close(
        rgb(resized.pixel(5, 45)),
        a.expected_sky(5, 45),
        0.04,
        "resized A corner",
    );

    // Forgetting a view drops its atmosphere state with its targets.
    rig.scene.forget_view(a.id);
    assert_eq!(rig.controls.view_count(), 1);
    assert!(rig.controls.get(a.id)?.is_none());
    assert_close(
        rgb(rig.render(&b)?.pixel(20, 14)),
        b.expected_sky(20, 14),
        0.05,
        "B after forgetting A",
    );
    // Rendering the forgotten id again without settings draws no sky.
    let mut gone = a.clone();
    gone.settings = None;
    assert!(all_pixels(&rig.render(&gone)?).all(|p| p[..3] == [0.0; 3]));
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn orthographic_views_are_finite_and_use_the_view_axis() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(30);
    shot.ortho = true;
    shot.pitch = 0.5;
    let image = rig.render(&shot)?;
    assert!(all_pixels(&image).all(|p| p.iter().all(|v| v.is_finite())));
    // Every orthographic ray shares one direction, so the sky is uniform.
    let first = image.pixel(1, 1);
    assert!(all_pixels(&image).all(|p| (0..3).all(|k| (p[k] - first[k]).abs() < 1e-3)));
    assert!(first[2] > 1e-3);
    Ok(())
}

/// Projection jitter (render pixels) and the relative tolerance of its checks.
/// Large enough that ignoring the jitter fails the same comparison.
const JITTER: [f32; 2] = [0.95, -0.9];
const JITTER_TOLERANCE: f64 = 0.02;

/// A jittered projection moves the rasterized image and the reconstructed rays
/// together: sky pixels and an aerial-perspective wall still match the
/// reference evaluated at the shifted direction.
#[test]
#[ignore = "requires a GPU adapter"]
fn jittered_views_use_the_shifted_ray_for_sky_and_aerial_perspective() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(40);
    shot.sun_elevation = 35.0;
    shot.sun_azimuth = 60.0;
    shot.pitch = 0.3;
    shot.jitter = JITTER;
    let plain = rig.render(&Shot {
        jitter: [0.0; 2],
        ..shot.clone()
    })?;
    let jittered = rig.render(&shot)?;
    assert_ne!(plain.pixels, jittered.pixels, "jitter moves the sky");
    let unjittered = Shot {
        jitter: [0.0; 2],
        ..shot.clone()
    };
    for (x, y) in [(3, 3), (32, 10), (60, 20), (20, 33)] {
        assert_close(
            rgb(jittered.pixel(x, y)),
            shot.expected_sky(x, y),
            JITTER_TOLERANCE,
            &format!("jittered sky pixel ({x},{y})"),
        );
    }
    // Discriminating: wherever the unshifted ray would fall outside the tolerance
    // (steep gradients: horizon, sun limb), the image must still match the shifted
    // reference. A shader that ignored the jitter fails every one of those pixels.
    let [w, h] = shot.size;
    let mut steep = 0;
    for y in 0..h {
        for x in 0..w {
            let want = shot.expected_sky(x, y);
            if misses(unjittered.expected_sky(x, y), want, JITTER_TOLERANCE) {
                steep += 1;
                assert_close(
                    rgb(jittered.pixel(x, y)),
                    want,
                    JITTER_TOLERANCE,
                    &format!("jitter-sensitive sky pixel ({x},{y})"),
                );
            }
        }
    }
    assert!(steep >= 20, "only {steep} jitter-sensitive sky pixels");

    // An opaque wall: distance follows the jittered ray, not the pixel centre.
    shot.pitch = 0.0;
    shot.sun_azimuth = 90.0;
    let distance = 40_000.0f32;
    rig.set_wall(Some(([0.2; 3], shot.wall_depth(distance))));
    let image = rig.render(&shot)?;
    let wall_reference = |shot: &Shot, x: u32, y: u32| -> [f64; 3] {
        let (inscatter, transmittance) = aerial(
            &shot.model(),
            shot.altitude,
            shot.dir(x, y),
            shot.sun(),
            shot.irradiance(),
            shot.wall_distance(x, y, distance),
        );
        std::array::from_fn(|k| 0.2 * transmittance[k] + inscatter[k])
    };
    let mut sensitive = 0;
    for y in 0..h {
        for x in 0..w {
            let want = wall_reference(&shot, x, y);
            let reach = shot.wall_distance(x, y, distance);
            if (x, y) == (32, 18) || (x, y) == (6, 4) || (x, y) == (58, 30) {
                assert_close(
                    rgb(image.pixel(x, y)),
                    want,
                    JITTER_TOLERANCE,
                    &format!("jittered wall pixel ({x},{y}) at {reach:.0} m"),
                );
            }
            // Wherever ignoring the jitter would leave the tolerance, the image
            // must still follow the jittered ray and distance.
            if misses(wall_reference(&unjittered, x, y), want, JITTER_TOLERANCE) {
                sensitive += 1;
                assert_close(
                    rgb(image.pixel(x, y)),
                    want,
                    JITTER_TOLERANCE,
                    &format!("jitter-sensitive wall pixel ({x},{y}) at {reach:.0} m"),
                );
            }
        }
    }
    assert!(
        sensitive >= 20,
        "only {sensitive} jitter-sensitive wall pixels"
    );
    Ok(())
}

/// Largest error of a table: `relative` of each reference texel plus `floor`.
fn assert_table(image: &HdrImage, texels: &[[f64; 3]], relative: f64, floor: f64, what: &str) {
    assert_eq!(image.pixels.len(), texels.len(), "{what}");
    for (i, (pixel, want)) in image.pixels.iter().zip(texels).enumerate() {
        let (got, x, y) = (
            rgb(*pixel),
            i as u32 % image.size[0],
            i as u32 / image.size[0],
        );
        assert!(
            (0..3).all(|k| (got[k] - want[k]).abs() <= relative * want[k] + floor),
            "{what} texel ({x},{y}): {got:?} vs reference {want:?}"
        );
    }
}

/// Both baked tables equal their CPU twins, for the default and a hazier,
/// smaller planet, and a view's tables follow its settings.
#[test]
#[ignore = "requires a GPU adapter"]
fn baked_tables_match_the_cpu_tables_and_follow_the_medium() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let hazy = AtmosphereSettings {
        planet_radius: 600_000.0,
        atmosphere_radius: 660_000.0,
        mie_scattering: 4.0e-5,
        mie_scale_height: 2500.0,
        ground_albedo: [0.7, 0.5, 0.2],
        ..Default::default()
    };
    let shot = Shot::new(50);
    for settings in [AtmosphereSettings::default(), hazy, Default::default()] {
        rig.render(&Shot {
            settings: Some(settings),
            ..shot.clone()
        })?;
        let luts = rig
            .controls
            .luts(&rig.gpu, shot.id)?
            .ok_or("the view has tables")?;
        let images = luts.read_back(&rig.gpu)?;
        rig.gpu.check_errors()?;
        assert_eq!(images.transmittance.size, TRANSMITTANCE_SIZE);
        assert_eq!(images.multi_scattering.size, MULTI_SCATTERING_SIZE);
        let model = model_of(settings);
        assert_table(
            &images.transmittance,
            model.transmittance_texels(),
            0.01,
            1.0e-5,
            "transmittance",
        );
        assert_table(
            &images.multi_scattering,
            model.multi_scattering_texels(),
            0.02,
            2.0e-5,
            "multiple scattering",
        );
    }
    // Without settings there is nothing to bake.
    rig.controls.set(shot.id, None)?;
    assert!(rig.controls.luts(&rig.gpu, shot.id)?.is_none());
    Ok(())
}

/// Every pixel of day, sunset, twilight and high-altitude views, horizon rows
/// included, against the reference that does not use a sky-view table.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_sky_view_table_matches_per_ray_integration_everywhere() -> Result<()> {
    let mut rig = Rig::new(true)?;
    for (altitude, sun_elevation, pitch, yaw) in [
        (2.0, 60.0, 0.35, 0.0),
        (2.0, 2.0, 0.05, 0.0),
        (2.0, -4.0, 0.2, 0.0),
        (500.0, 8.0, 0.0, 2.5),
        (30_000.0, 50.0, -0.1, 0.0),
        // On the surface itself: the lower half is the planet, not the sky.
        (0.0, 40.0, -0.1, 1.0),
    ] {
        let shot = Shot {
            altitude,
            sun_elevation,
            pitch,
            yaw,
            // The disk's limb is steeper than a pixel: other tests cover it.
            settings: Some(AtmosphereSettings {
                sun_angular_diameter: 0.0,
                ..Default::default()
            }),
            ..Shot::new(51)
        };
        let image = rig.render(&shot)?;
        for y in 0..shot.size[1] {
            for x in 0..shot.size[0] {
                assert_close(
                    rgb(image.pixel(x, y)),
                    shot.expected_sky(x, y),
                    0.04,
                    &format!("{altitude} m, sun {sun_elevation}, pixel ({x},{y})"),
                );
            }
        }
    }
    Ok(())
}

/// With the sun 3 degrees below the horizon the sky still glows, and the
/// forward peak of a very anisotropic haze keeps its shape.
#[test]
#[ignore = "requires a GPU adapter"]
fn twilight_glows_and_a_sharp_mie_peak_is_not_blurred() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut dusk = Shot::new(52);
    dusk.sun_elevation = -3.0;
    dusk.pitch = 1.4;
    dusk.lux = 1000.0;
    let zenith = rgb(rig.render(&dusk)?.pixel(32, 18));
    assert!(zenith.iter().all(|v| *v > 0.05), "{zenith:?}");
    assert_close(zenith, dusk.expected_sky(32, 18), 0.04, "dusk zenith");

    let mut sharp = Shot::new(52);
    sharp.sun_elevation = 15.0;
    sharp.pitch = 0.2;
    sharp.settings = Some(AtmosphereSettings {
        mie_anisotropy: 0.98,
        sun_angular_diameter: 0.0,
        ..Default::default()
    });
    let image = rig.render(&sharp)?;
    for y in 8..26 {
        assert_close(
            rgb(image.pixel(32, y)),
            sharp.expected_sky(32, y),
            0.04,
            &format!("sharp peak row {y}"),
        );
    }
    Ok(())
}

/// A sun attenuated for surfaces leaves the sky as it was: the frame keeps the
/// irradiance above the atmosphere.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_sky_ignores_the_attenuation_of_the_surface_sun() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(53);
    shot.sun_elevation = 4.0;
    shot.pitch = 0.2;
    let plain = rig.render(&shot)?;
    shot.attenuated = true;
    let attenuated = rig.render(&shot)?;
    for (a, b) in all_pixels(&attenuated).zip(all_pixels(&plain)) {
        assert_close(rgb(a), rgb(b), 0.002, "sky with an attenuated light");
    }
    Ok(())
}

/// A quad across the whole view of a level camera 2 m up, `distance` metres in
/// front of it, facing it.
fn screen(distance: f32) -> Mat4 {
    Mat4::from_translation(Vec3::new(0.0, 2.0, -distance))
        * Mat4::from_scale(Vec3::new(2.0 * distance, 2.0 * distance, 1.0))
}

fn grey(alpha: f32, unlit: bool) -> MaterialParams {
    MaterialParams {
        tint: [0.2, 0.2, 0.2, alpha],
        unlit,
        roughness: 1.0,
        transparent: true,
        ..Default::default()
    }
}

/// Blended meshes get the aerial perspective of their own distance, before
/// their alpha, and none when the feature or its volume is off.
#[test]
#[ignore = "requires a GPU adapter"]
fn blended_meshes_get_the_aerial_perspective_of_their_distance() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(60);
    shot.sun_elevation = 45.0;
    shot.sun_azimuth = 90.0;
    shot.sky = false;
    let expected = |shot: &Shot, x: u32, y: u32, distance: f32, alpha: f64| -> [f64; 3] {
        let (inscatter, transmittance) = aerial(
            &shot.model(),
            shot.altitude,
            shot.dir(x, y),
            shot.sun(),
            shot.irradiance(),
            shot.wall_distance(x, y, distance),
        );
        std::array::from_fn(|k| alpha * (0.2 * transmittance[k] + inscatter[k]))
    };
    // At and above the horizon, where the reference is not cut by the planet.
    let pixels = [(32, 18), (8, 4), (58, 10)];
    for distance in [300.0f32, 3_000.0, 30_000.0] {
        for alpha in [1.0f32, 0.5] {
            rig.quads = vec![(screen(distance), grey(alpha, true))];
            let image = rig.render(&shot)?;
            for (x, y) in pixels {
                assert_close(
                    rgb(image.pixel(x, y)),
                    expected(&shot, x, y, distance, f64::from(alpha)),
                    0.05,
                    &format!("alpha {alpha} at {distance} m, pixel ({x},{y})"),
                );
            }
        }
    }
    // The nearer of two sheets is added over the farther one.
    rig.quads = vec![
        (screen(3_000.0), grey(0.5, true)),
        (screen(30_000.0), grey(1.0, true)),
    ];
    let pixel = rgb(rig.render(&shot)?.pixel(32, 18));
    let near = expected(&shot, 32, 18, 3_000.0, 0.5);
    let far = expected(&shot, 32, 18, 30_000.0, 1.0);
    let both = std::array::from_fn(|k| near[k] + 0.5 * far[k]);
    assert_close(pixel, both, 0.05, "two sheets");

    // Off, with the pass or alone: the plain tint.
    rig.quads = vec![(screen(30_000.0), grey(1.0, true))];
    for (aerial, blend_air) in [(false, true), (true, false)] {
        let off = Shot {
            aerial,
            blend_air,
            ..shot.clone()
        };
        assert_close(
            rgb(rig.render(&off)?.pixel(32, 18)),
            [0.2; 3],
            0.002,
            "aerial perspective off",
        );
    }
    Ok(())
}

/// An opaque and a fully covering blended mesh look the same: both paths apply
/// the same air, sunlight and sky light, each once.
#[test]
#[ignore = "requires a GPU adapter"]
fn opaque_and_blended_meshes_are_lit_and_tinted_alike() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(61);
    // Behind the camera, on the quad.
    shot.sun_elevation = 6.0;
    shot.sun_azimuth = 180.0;
    shot.attenuated = true;
    for distance in [20.0f32, 2_000.0, 20_000.0] {
        let blended = grey(1.0, false);
        rig.quads = vec![(screen(distance), blended)];
        let through_volume = rig.render(&shot)?;
        rig.quads = vec![(
            screen(distance),
            MaterialParams {
                transparent: false,
                ..blended
            },
        )];
        let full_screen = rig.render(&shot)?;
        for (x, y) in [(32, 18), (8, 4), (58, 10)] {
            assert_close(
                rgb(through_volume.pixel(x, y)),
                rgb(full_screen.pixel(x, y)),
                0.04,
                &format!("{distance} m, pixel ({x},{y})"),
            );
        }
    }
    Ok(())
}

/// Looking down, the scaled path of both paths ends at the planet, however large
/// the scale: about 420 m away here, instead of 100 km.
#[test]
#[ignore = "requires a GPU adapter"]
fn scaled_air_ends_at_the_planet_for_opaque_and_blended_meshes() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let blended = grey(1.0, true);
    let opaque = MaterialParams {
        transparent: false,
        ..blended
    };
    for (scale, ortho) in [(2.0, false), (1000.0, false), (1000.0, true)] {
        let shot = Shot {
            altitude: 300.0,
            pitch: -std::f32::consts::FRAC_PI_4,
            sun_elevation: 45.0,
            sun_azimuth: 90.0,
            settings: Some(AtmosphereSettings {
                aerial_perspective_scale: scale,
                ..Default::default()
            }),
            ortho,
            ..Shot::new(68)
        };
        // Above the ground, facing the camera, across the whole view.
        let world = shot.world_from_view()
            * Mat4::from_translation(Vec3::new(0.0, 0.0, -60.0))
            * Mat4::from_scale(Vec3::new(120.0, 120.0, 1.0));
        rig.quads = vec![(world, blended)];
        let through_volume = rig.render(&shot)?;
        rig.quads = vec![(world, opaque)];
        let full_screen = rig.render(&shot)?;
        for (x, y) in [(32, 18), (8, 4), (58, 10), (32, 34)] {
            let expected = rgb(full_screen.pixel(x, y));
            assert_close(
                rgb(through_volume.pixel(x, y)),
                expected,
                0.04,
                &format!("scale {scale}, ortho {ortho}, pixel ({x},{y})"),
            );
            // Little air: the grey of the surface still dominates.
            assert_close(expected, [0.2; 3], 0.5, "clipped opaque path");
        }
    }
    Ok(())
}

/// The sky takes no light away from a channel that a rough metal does not reflect.
#[test]
#[ignore = "requires a GPU adapter"]
fn sky_reflections_on_black_metal_channels_are_not_negative() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(69);
    // Behind the quad, which only the sky lights.
    shot.sun_azimuth = 0.0;
    shot.lux = 1000.0;
    shot.aerial = false;
    rig.quads = vec![(
        screen(10.0),
        MaterialParams {
            tint: [1.0, 0.0, 0.0, 1.0],
            metallic: 1.0,
            roughness: 1.0,
            ..Default::default()
        },
    )];
    let image = rig.render(&shot)?;
    assert!(image.pixel(32, 18)[0] > 1.0, "the sky lights the metal");
    for p in all_pixels(&image) {
        assert!(p[..3].iter().all(|v| *v >= 0.0), "{p:?}");
    }
    Ok(())
}

/// What the sky adds to the centre pixel of the quads of `rig`.
fn sky_light(rig: &mut Rig, shot: &Shot) -> Result<[f64; 3]> {
    let lit = rgb(rig.render(shot)?.pixel(32, 18));
    let direct = rgb(rig
        .render(&Shot {
            sky_light: false,
            ..shot.clone()
        })?
        .pixel(32, 18));
    Ok(std::array::from_fn(|k| lit[k] - direct[k]))
}

/// Cosine-weighted mean radiance of the reference sky, without its sun disk, on
/// a surface facing `n`.
fn mean_radiance(shot: &Shot, n: DVec3) -> [f64; 3] {
    let (rings, spokes) = (24, 48);
    let (t, b) = n.any_orthonormal_pair();
    let (model, sun, irradiance) = (shot.model(), shot.sun(), shot.irradiance());
    let mut sum = [0.0; 3];
    for i in 0..rings {
        let square = (f64::from(i) + 0.5) / f64::from(rings);
        for j in 0..spokes {
            let phi = std::f64::consts::TAU * (f64::from(j) + 0.5) / f64::from(spokes);
            let side = t * phi.cos() + b * phi.sin();
            let dir = side * square.sqrt() + n * (1.0 - square).sqrt();
            let sky = sky_radiance(&model, shot.altitude, dir.to_array(), sun, irradiance, 0.0);
            for k in 0..3 {
                sum[k] += sky[k] / f64::from(rings * spokes);
            }
        }
    }
    sum
}

/// A white rough surface gets the mean radiance of the sky and the ground it
/// faces, and a mirror shows the sky it reflects.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_sky_lights_rough_surfaces_and_shows_in_mirrors() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut level = Shot::new(62);
    level.sun_elevation = 35.0;
    level.sun_azimuth = 60.0;
    // The surface's own colours, without the air in front of it.
    level.aerial = false;
    let mut down = level.clone();
    down.pitch = -std::f32::consts::FRAC_PI_2;
    let rough = MaterialParams {
        roughness: 1.0,
        ..Default::default()
    };
    let floor = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    for (shot, world, normal) in [
        (&level, screen(10.0), DVec3::Z),
        (&down, floor * Mat4::from_scale(Vec3::splat(4.0)), DVec3::Y),
    ] {
        rig.quads = vec![(world, rough)];
        let light = sky_light(&mut rig, shot)?;
        // Diffuse share 1 - 0.04 plus the split sum 0.0157 of the specular lobe,
        // which at roughness 1 sees about the same mean.
        let expected = mean_radiance(shot, normal).map(|v| v * (0.96 + 0.0157));
        eprintln!("facing {normal}: {light:?} reference {expected:?}");
        assert_close(light, expected, 0.06, "rough surface");
    }

    let mirror = MaterialParams {
        metallic: 1.0,
        roughness: 0.0,
        ..Default::default()
    };
    for elevation in [20.0f32, 60.0] {
        // Tilted so that the view axis reflects to `elevation` behind the camera.
        let e = elevation.to_radians();
        let world = Mat4::from_translation(Vec3::new(0.0, 2.0, -10.0))
            * Mat4::from_rotation_x(-0.5 * e)
            * Mat4::from_scale(Vec3::splat(4.0));
        rig.quads = vec![(world, mirror)];
        let e = f64::from(e);
        let expected = sky_radiance(
            &level.model(),
            level.altitude,
            [0.0, e.sin(), e.cos()],
            level.sun(),
            level.irradiance(),
            0.0,
        );
        assert_close(
            sky_light(&mut rig, &level)?,
            expected,
            0.05,
            &format!("mirror toward {elevation} degrees"),
        );
    }
    Ok(())
}

fn empty_environment() -> EnvironmentData {
    let mips = (0..3)
        .map(|mip| {
            std::array::from_fn(|_| {
                let edge = 4u32 >> mip;
                RadianceImage::new([edge; 2], vec![[0.0; 3]; (edge * edge) as usize]).unwrap()
            })
        })
        .collect();
    EnvironmentData::new(DiffusePolynomial::new([[0.0; 3]; 9]).unwrap(), mips).unwrap()
}

/// With native image-based lighting the sky is the global environment of a scene
/// that has none, and leaves an authored one alone.
#[test]
#[ignore = "requires a GPU adapter"]
fn the_sky_stands_in_for_a_missing_global_environment() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut shot = Shot::new(63);
    shot.aerial = false;
    rig.quads = vec![(
        screen(10.0),
        MaterialParams {
            roughness: 1.0,
            ..Default::default()
        },
    )];
    let legacy = sky_light(&mut rig, &shot)?;
    assert!(legacy.iter().all(|v| *v > 0.01), "{legacy:?}");
    let resources = Arc::new(GpuIndirectResources::prepare(
        &rig.gpu,
        &[empty_environment()],
        &[],
        &BrdfLut::prepare(32, 1024)?,
    )?);
    let missing = IndirectScene::new(resources.clone(), None, vec![])?;
    rig.scene.set_indirect(shot.id, Some(Arc::new(missing)))?;
    // The two paths differ only in their environment BRDF.
    assert_close(
        sky_light(&mut rig, &shot)?,
        legacy,
        0.03,
        "native image-based lighting without an environment",
    );
    let black = EnvironmentLighting::new(0, Quat::IDENTITY, 1.0)?;
    let authored = IndirectScene::new(resources, Some(black), vec![])?;
    rig.scene.set_indirect(shot.id, Some(Arc::new(authored)))?;
    assert_eq!(
        sky_light(&mut rig, &shot)?,
        [0.0; 3],
        "authored environment"
    );
    Ok(())
}

/// Two suns add up in the sky and in the air before opaque and blended surfaces,
/// in a view that had one sun before and has one again.
#[test]
#[ignore = "requires a GPU adapter"]
fn two_suns_add_up_in_the_sky_and_in_the_air() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mut one = Shot::new(64);
    one.sun_elevation = 30.0;
    one.sun_azimuth = 100.0;
    one.pitch = 0.3;
    let alone = rig.render(&one)?;
    let two = Shot {
        second: Some((12.0, -80.0, 5.0)),
        ..one.clone()
    };
    let image = rig.render(&two)?;
    let sum = |a: [f64; 3], b: [f64; 3]| -> [f64; 3] { std::array::from_fn(|k| a[k] + b[k]) };
    for (x, y) in [(3, 3), (32, 10), (60, 20), (20, 33)] {
        let expected = sum(one.expected_sky(x, y), two.only_second().expected_sky(x, y));
        assert_close(
            rgb(image.pixel(x, y)),
            expected,
            0.04,
            &format!("two suns, pixel ({x},{y})"),
        );
    }
    // The host's attenuation of both lights leaves the sky alone.
    let attenuated = rig.render(&Shot {
        attenuated: true,
        ..two.clone()
    })?;
    for (a, b) in all_pixels(&attenuated).zip(all_pixels(&image)) {
        assert_close(rgb(a), rgb(b), 0.002, "sky with attenuated lights");
    }
    assert_eq!(rig.render(&one)?.pixels, alone.pixels, "one sun again");

    let level = Shot {
        pitch: 0.0,
        sky: false,
        ..two.clone()
    };
    let distance = 10_000.0f32;
    let toward = |shot: &Shot| {
        aerial(
            &shot.model(),
            shot.altitude,
            shot.dir(32, 18),
            shot.sun(),
            shot.irradiance(),
            f64::from(distance),
        )
    };
    let ((a, transmittance), (b, _)) = (toward(&level), toward(&level.only_second()));
    let expected = std::array::from_fn(|k| 0.2 * transmittance[k] + a[k] + b[k]);
    for transparent in [false, true] {
        let params = MaterialParams {
            transparent,
            ..grey(1.0, true)
        };
        rig.quads = vec![(screen(distance), params)];
        assert_close(
            rgb(rig.render(&level)?.pixel(32, 18)),
            expected,
            0.05,
            &format!("two suns, blended {transparent}"),
        );
    }
    Ok(())
}

/// Each sun loses the light its own path costs: here the first one has set and
/// only the second one, low behind the camera, lights the wall.
#[test]
#[ignore = "requires a GPU adapter"]
fn every_sun_is_attenuated_on_surfaces() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let shot = Shot {
        sun_elevation: -10.0,
        second: Some((4.0, 180.0, 5.0)),
        attenuated: true,
        aerial: false,
        sky_light: false,
        ..Shot::new(65)
    };
    rig.quads = vec![(screen(10.0), grey(1.0, false))];
    let plain = rgb(rig
        .render(&Shot {
            settings: None,
            ..shot.clone()
        })?
        .pixel(32, 18));
    assert!(plain[0] > 0.1, "{plain:?}");
    let reached = sunlight(
        shot.model().medium(),
        shot.altitude,
        shot.only_second().sun(),
        0.5 * f64::from(AtmosphereSettings::default().sun_angular_diameter),
    );
    let expected = std::array::from_fn(|k| plain[k] * reached[k]);
    let actual = rgb(rig.render(&shot)?.pixel(32, 18));
    assert_close(actual, expected, 0.01, "second sun");
    assert!(actual[0] > 2.0 * actual[2], "red: {actual:?}");
    Ok(())
}

/// Meshes of a view without an atmosphere render as in a pipeline that never
/// registered one, also after the view had one.
#[test]
#[ignore = "requires a GPU adapter"]
fn meshes_without_an_atmosphere_are_unchanged() -> Result<()> {
    let mut baseline = Rig::new(false)?;
    let mut rig = Rig::new(true)?;
    let quads = vec![
        (screen(50.0), MaterialParams::default()),
        (screen(20.0), grey(0.5, false)),
    ];
    baseline.quads = quads.clone();
    rig.quads = quads;
    let mut shot = Shot::new(66);
    shot.sun_azimuth = 150.0;
    let plain = baseline.render(&shot)?;
    let with = rig.render(&shot)?;
    assert_ne!(with.pixels, plain.pixels, "the atmosphere shows");
    let unset = Shot {
        settings: None,
        ..shot.clone()
    };
    assert_eq!(rig.render(&unset)?.pixels, plain.pixels, "no settings");
    let disabled = Shot {
        sky: false,
        aerial: false,
        ..shot.clone()
    };
    assert_eq!(rig.render(&disabled)?.pixels, plain.pixels, "features off");
    assert_eq!(rig.render(&shot)?.pixels, with.pixels, "and on again");
    Ok(())
}

/// Extreme but valid media, altitudes and suns give finite sky light and
/// aerial perspective.
#[test]
#[ignore = "requires a GPU adapter"]
fn sky_light_and_blended_air_stay_finite() -> Result<()> {
    let mut rig = Rig::new(true)?;
    let mirror = MaterialParams {
        metallic: 1.0,
        roughness: 0.0,
        ..Default::default()
    };
    let dense = AtmosphereSettings {
        rayleigh_scattering: [0.01; 3],
        rayleigh_scale_height: 1.0e6,
        mie_scattering: 0.01,
        mie_absorption: 0.0,
        mie_scale_height: 1.0e6,
        mie_anisotropy: 0.99,
        aerial_perspective_scale: 1000.0,
        ..Default::default()
    };
    let empty = AtmosphereSettings {
        rayleigh_scattering: [0.0; 3],
        mie_scattering: 0.0,
        mie_absorption: 0.0,
        ozone_absorption: [0.0; 3],
        ..Default::default()
    };
    for settings in [AtmosphereSettings::default(), dense, empty] {
        for altitude in [0.0, 30_000.0, 400_000.0, 1.0e13] {
            for ortho in [false, true] {
                let shot = Shot {
                    settings: Some(settings),
                    sun_elevation: 90.0,
                    second: Some((0.0, 120.0, 1000.0)),
                    ortho,
                    ..Shot::new(67)
                };
                // The quads stay near the camera, whose world height is small: only
                // the frame's altitude is extreme.
                rig.quads = vec![(screen(50.0), mirror), (screen(20.0), grey(0.5, false))];
                let image = rig.render_at(&shot, altitude)?;
                assert!(
                    all_pixels(&image).all(|p| p.iter().all(|v| v.is_finite())),
                    "{settings:?} at {altitude} m"
                );
            }
        }
    }
    Ok(())
}
