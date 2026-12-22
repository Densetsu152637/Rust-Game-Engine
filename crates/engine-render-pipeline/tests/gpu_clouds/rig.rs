//! The pipeline, camera and comparisons that the cloud readbacks share.

pub(super) use engine_render_pipeline::BoxResult as Result;
pub(super) use engine_render_pipeline::atmosphere::{
    ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_FEATURE, AtmosphereControls, AtmosphereFrame,
    AtmosphereSettings,
};
pub(super) use engine_render_pipeline::clouds::{
    CLOUD_SHADOWS_FEATURE, CLOUDS_FEATURE, CloudControls, CloudFrame, CloudSettings, CloudWeather,
    composite, register_features, slab_transmittance, sun_visibility,
};
pub(super) use engine_render_pipeline::fog::{
    FOG_FEATURE, FogControls, FogFrame, FogRay, FogSettings, FogVolume, FogVolumeShape,
    FroxelSettings, fogged, fogged_with_volumes,
};
pub(super) use engine_render_pipeline::*;
pub(super) use engine_render_wgpu::WgpuOptions;
pub(super) use glam::{DQuat, DVec3, EulerRot, Mat4, Quat, Vec3};
pub(super) use std::sync::{Arc, Mutex};

pub(super) const FOV: f32 = 1.0;
pub(super) const NEAR: f32 = 1.0;
pub(super) const FAR: f32 = 2.0e5;
pub(super) const SUN_LUX: f32 = 3.0;

pub(super) type Wall = Arc<Mutex<Option<([f32; 3], f32)>>>;

pub(super) const WALL_WGSL: &str = r#"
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

/// Opaque stage producer: a fullscreen opaque wall at a fixed depth. It ignores the depth
/// that is there, so it runs before the meshes.
pub(super) struct WallProducer {
    wall: Wall,
    layout: Option<wgpu::BindGroupLayout>,
    pipeline: Option<wgpu::RenderPipeline>,
}

impl PipelineFeature for WallProducer {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.wall", Stage::Opaque).before(names::OPAQUE)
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

#[derive(Clone)]
pub(super) struct Shot {
    pub(super) id: ViewId,
    pub(super) size: [u32; 2],
    /// Camera position relative to the applied origin.
    pub(super) camera: [f32; 3],
    /// Applied floating origin (absolute = origin + camera).
    pub(super) origin: [f64; 3],
    pub(super) yaw: f32,
    pub(super) pitch: f32,
    pub(super) sun_elevation: f32,
    pub(super) sun_azimuth: f32,
    pub(super) lux: f32,
    pub(super) ambient: f32,
    pub(super) time: f64,
    pub(super) settings: Option<CloudSettings>,
    pub(super) clouds: bool,
    pub(super) sun: bool,
    /// Sub-pixel projection jitter in render pixels (x right, y down).
    pub(super) jitter: [f32; 2],
    pub(super) fog: Option<FogSettings>,
    pub(super) atmosphere: bool,
    /// The atmosphere when it is on.
    pub(super) air: AtmosphereSettings,
    /// The clouds follow the atmosphere ([`Rig::linked`]) and the sun on surfaces
    /// is attenuated, as the desktop host does.
    pub(super) linked: bool,
    /// Fog volumes, drawn while `fog` is set.
    pub(super) volumes: Vec<FogVolume>,
    /// A camera cut: the host asks for a reset of every history.
    pub(super) cut: bool,
}

/// A layer 100..300 m above sea level, uniform, no light: the pixel is the
/// wall times the closed-form slab transmittance.
pub(super) fn slab() -> CloudSettings {
    CloudSettings {
        base_altitude: 100.0,
        top_altitude: 300.0,
        density: 0.005,
        coverage: 1.0,
        albedo: [1.0; 3],
        anisotropy: 0.0,
        noise_amount: 0.0,
        noise_scale: 80.0,
        noise_octaves: 2,
        primary_steps: 96,
        light_steps: 6,
        light_distance: 200.0,
        sun_intensity: 1.0,
        ambient_intensity: 1.0,
        multiple_scattering: true,
        max_distance: 20_000.0,
        ..Default::default()
    }
}

/// A broken, lumpy layer at the same altitudes.
pub(super) fn lumpy() -> CloudSettings {
    CloudSettings {
        density: 0.012,
        coverage: 0.6,
        noise_amount: 1.0,
        noise_seed: 5,
        ..slab()
    }
}

impl Shot {
    pub(super) fn new(id: u64) -> Self {
        Self {
            id: ViewId(id),
            size: [65, 37],
            camera: [0.0, 2.0, 0.0],
            origin: [0.0; 3],
            yaw: 0.0,
            pitch: 0.6,
            sun_elevation: 35.0,
            sun_azimuth: 0.0,
            lux: SUN_LUX,
            ambient: 0.0,
            time: 0.0,
            settings: Some(slab()),
            clouds: true,
            sun: false,
            jitter: [0.0; 2],
            fog: None,
            atmosphere: false,
            air: AtmosphereSettings::default(),
            linked: false,
            volumes: Vec::new(),
            cut: false,
        }
    }

    pub(super) fn projection(&self) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(
            FOV,
            self.size[0] as f32 / self.size[1] as f32,
            NEAR,
            FAR,
        )
    }

    pub(super) fn world_from_view(&self) -> Mat4 {
        Mat4::from_rotation_translation(
            Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0),
            Vec3::from(self.camera),
        )
    }

    pub(super) fn absolute(&self) -> [f64; 3] {
        std::array::from_fn(|k| self.origin[k] + f64::from(self.camera[k]))
    }

    pub(super) fn frame(&self) -> CloudFrame {
        CloudFrame::new(
            self.settings.expect("shot has settings"),
            self.absolute(),
            self.time,
        )
        .unwrap()
    }

    pub(super) fn atmosphere_frame(&self) -> AtmosphereFrame {
        AtmosphereFrame::new(self.air, self.absolute()[1]).unwrap()
    }

    /// The clouds as they are drawn: in the atmosphere when they follow it.
    pub(super) fn drawn(&self) -> CloudFrame {
        if self.linked {
            self.frame().in_atmosphere(self.atmosphere_frame())
        } else {
            self.frame()
        }
    }

    pub(super) fn fog_frame(&self) -> FogFrame {
        FogFrame::new(self.fog.expect("shot has fog"), self.absolute(), self.time).unwrap()
    }

    /// Unit vector toward the sun.
    pub(super) fn sun_dir(&self) -> [f64; 3] {
        let (e, a) = (
            f64::from(self.sun_elevation).to_radians(),
            f64::from(self.sun_azimuth).to_radians(),
        );
        [e.cos() * a.sin(), e.sin(), -e.cos() * a.cos()]
    }

    /// The sun as the CPU reference takes it, `None` without a light.
    pub(super) fn sun_light(&self) -> Option<([f64; 3], [f64; 3])> {
        self.sun.then(|| (self.sun_dir(), [f64::from(self.lux); 3]))
    }

    pub(super) fn rotation(&self) -> DQuat {
        DQuat::from_euler(
            EulerRot::YXZ,
            f64::from(self.yaw),
            f64::from(self.pitch),
            0.0,
        )
    }

    /// World direction of the centre of pixel (x, y).
    pub(super) fn dir(&self, x: u32, y: u32) -> [f64; 3] {
        (self.rotation() * self.local_dir(x, y)).to_array()
    }

    /// View-space unit direction of pixel (x, y). Jitter translates the
    /// rasterized image by `jitter` pixels, so the pixel shows the ray through
    /// the unjittered position `(x + 0.5 - jx, y + 0.5 - jy)`.
    pub(super) fn local_dir(&self, x: u32, y: u32) -> DVec3 {
        let aspect = f64::from(self.size[0]) / f64::from(self.size[1]);
        let tan = (f64::from(FOV) * 0.5).tan();
        let px = f64::from(x) + 0.5 - f64::from(self.jitter[0]);
        let py = f64::from(y) + 0.5 - f64::from(self.jitter[1]);
        let nx = px / f64::from(self.size[0]) * 2.0 - 1.0;
        let ny = 1.0 - py / f64::from(self.size[1]) * 2.0;
        DVec3::new(nx * tan * aspect, ny * tan, -1.0).normalize()
    }

    /// Distance to a wall at view depth `z` along pixel (x, y)'s ray.
    pub(super) fn wall_distance(&self, x: u32, y: u32, z: f32) -> f64 {
        f64::from(z) / -self.local_dir(x, y).z
    }

    /// Depth value of a wall at view depth `z`.
    pub(super) fn wall_depth(&self, z: f32) -> f32 {
        let clip = self.projection() * glam::Vec4::new(0.0, 0.0, -z, 1.0);
        clip.z / clip.w
    }

    /// CPU reference pixel: `scene` (a wall at view depth `z`, or the sky when
    /// `z` is `None`) with the clouds over it.
    pub(super) fn expected(&self, x: u32, y: u32, scene: [f64; 3], z: Option<f32>) -> [f64; 3] {
        composite(
            &self.drawn(),
            self.dir(x, y),
            z.map(|z| self.wall_distance(x, y, z)),
            scene,
            self.sun_light(),
            [f64::from(self.ambient); 3],
        )
    }
}

pub(super) struct Rig {
    pub(super) gpu: GpuContext,
    pub(super) scene: ScenePipeline,
    pub(super) clouds: CloudControls,
    pub(super) fog: FogControls,
    pub(super) atmosphere: AtmosphereControls,
    pub(super) wall: Wall,
    /// Lit meshes, drawn after the wall.
    pub(super) meshes: Vec<SceneMesh<'static>>,
    pub(super) with_clouds: bool,
    pub(super) with_scattering: bool,
}

impl Rig {
    /// A pipeline with the clouds (and, for `scattering`, the atmosphere and
    /// the fog registered ahead of them in the same registry).
    pub(super) fn new(with_clouds: bool, with_scattering: bool) -> Result<Self> {
        let atmosphere = AtmosphereControls::default();
        Self::with_controls(
            with_clouds,
            with_scattering,
            CloudControls::default(),
            atmosphere,
        )
    }

    /// Clouds that follow the atmosphere of their view, with every other pass.
    pub(super) fn linked() -> Result<Self> {
        let atmosphere = AtmosphereControls::default();
        let clouds = CloudControls::with_atmosphere(atmosphere.clone());
        Self::with_controls(true, true, clouds, atmosphere)
    }

    pub(super) fn with_controls(
        with_clouds: bool,
        with_scattering: bool,
        clouds: CloudControls,
        atmosphere: AtmosphereControls,
    ) -> Result<Self> {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
        eprintln!("adapter: {}", gpu.adapter.get_info().name);
        let mut scene = ScenePipeline::new(gpu.clone())?;
        let fog = FogControls::default();
        let wall: Wall = Arc::new(Mutex::new(None));
        let mut registry = FeatureRegistry::default();
        registry.register(WallProducer {
            wall: wall.clone(),
            layout: None,
            pipeline: None,
        })?;
        if with_scattering {
            engine_render_pipeline::atmosphere::register_features(&mut registry, &atmosphere)?;
            engine_render_pipeline::fog::register_features(&mut registry, &fog)?;
        }
        if with_clouds {
            register_features(&mut registry, &clouds)?;
        }
        scene.add_features(registry)?;
        Ok(Self {
            gpu,
            scene,
            clouds,
            fog,
            atmosphere,
            wall,
            meshes: Vec::new(),
            with_clouds,
            with_scattering,
        })
    }

    pub(super) fn render(&mut self, shot: &Shot) -> Result<HdrImage> {
        let mut view = ViewData::new(
            shot.id,
            shot.world_from_view(),
            shot.projection(),
            shot.size,
            shot.size,
        )?;
        view.jitter = shot.jitter;
        view.reset_history = shot.cut;
        view.ambient = Vec3::splat(shot.ambient);
        if self.with_clouds {
            self.clouds
                .set(shot.id, shot.settings.map(|_| shot.frame()))?;
            view.features.set(CLOUDS_FEATURE, shot.clouds);
            let shadowed = shot.settings.is_some_and(|s| s.shadow_strength > 0.0);
            view.features.set(CLOUD_SHADOWS_FEATURE, shadowed);
        }
        let [x, y, z] = shot.sun_dir().map(|v| -v as f32);
        let mut lights = LightList {
            lights: if shot.sun {
                vec![Light::directional(Vec3::new(x, y, z), Vec3::ONE, shot.lux)]
            } else {
                vec![]
            },
        };
        if self.with_scattering {
            match shot.fog {
                Some(_) => {
                    self.fog
                        .set_with_volumes(shot.id, shot.fog_frame(), shot.volumes.clone())?;
                }
                None => self.fog.set(shot.id, None)?,
            }
            view.features.set(FOG_FEATURE, shot.fog.is_some());
            let mut atmosphere = shot.atmosphere.then(|| shot.atmosphere_frame());
            if let Some(frame) = atmosphere.as_mut().filter(|_| shot.linked) {
                frame.attenuate_sun(&mut lights);
            }
            self.atmosphere.set(shot.id, atmosphere)?;
            view.features.set(ATMOSPHERE_FEATURE, shot.atmosphere);
            view.features
                .set(ATMOSPHERE_AERIAL_FEATURE, shot.atmosphere);
        }
        let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("clouds test output"),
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
                meshes: &self.meshes,
                lights: &lights,
                world: None,
            },
            &target,
            &mut NoHost,
        )?;
        self.gpu.check_errors()?;
        Ok(self.scene.read_scene_hdr(shot.id)?)
    }

    pub(super) fn set_wall(&self, wall: Option<([f32; 3], f32)>) {
        *self.wall.lock().unwrap() = wall;
    }

    /// A wall of `colour` at view depth `z` for `shot`.
    pub(super) fn wall_at(&self, shot: &Shot, colour: [f32; 3], z: f32) {
        self.set_wall(Some((colour, shot.wall_depth(z))));
    }
}

pub(super) fn rgb(p: [f32; 4]) -> [f64; 3] {
    [p[0], p[1], p[2]].map(f64::from)
}

pub(super) fn luma(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

pub(super) fn assert_close(actual: [f64; 3], expected: [f64; 3], relative: f64, what: &str) {
    for k in 0..3 {
        let tolerance = relative * expected[k].abs() + 5.0e-4;
        assert!(
            (actual[k] - expected[k]).abs() <= tolerance,
            "{what}: channel {k} {actual:?} vs reference {expected:?}"
        );
    }
}

/// True when `actual` is outside the `assert_close` tolerance of `expected`.
pub(super) fn misses(actual: [f64; 3], expected: [f64; 3], relative: f64) -> bool {
    (0..3).any(|k| (actual[k] - expected[k]).abs() > relative * expected[k].abs() + 5.0e-4)
}

pub(super) fn max_difference(a: &HdrImage, b: &HdrImage) -> f32 {
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(p, q)| (0..3).map(move |k| (p[k] - q[k]).abs()))
        .fold(0.0, f32::max)
}

pub(super) fn mean_luma(image: &HdrImage) -> f64 {
    image.pixels.iter().map(|p| luma(rgb(*p))).sum::<f64>() / image.pixels.len() as f64
}

pub(super) const SAMPLES: [(u32, u32); 7] = [
    (2, 2),
    (32, 2),
    (60, 5),
    (32, 18),
    (10, 30),
    (55, 33),
    (3, 18),
];

/// Transmittance below which the early exit can leave a residual.
pub(super) const OPAQUE: f64 = 0.05;

/// Wall view depth far beyond the layer for every pixel.
pub(super) const BEYOND: f32 = 4000.0;

/// An unlit panel facing the camera of `shot`, `z` metres in front of it, over the part
/// `span` of the width of the view (-1 to 1).
pub(super) fn panel(
    gpu: &GpuContext,
    shot: &Shot,
    z: f32,
    span: [f32; 2],
    tint: [f32; 4],
    transparent: bool,
) -> SceneMesh<'static> {
    let half_height = (0.5 * FOV).tan() * z;
    let half_width = half_height * shot.size[0] as f32 / shot.size[1] as f32;
    let vertex = |x: f32, y: f32| EngineVertex {
        position: [x * half_width, y * 1.1 * half_height, -z],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 0.0, 1.0],
    };
    let [left, right] = span;
    let mesh = GpuMesh::from_engine_vertices(
        &gpu.device,
        "panel",
        &[
            vertex(left, -1.0),
            vertex(right, -1.0),
            vertex(right, 1.0),
            vertex(left, 1.0),
        ],
        &[0, 1, 2, 0, 2, 3],
    )
    .unwrap();
    SceneMesh {
        id: "panel",
        mesh,
        world_from_local: shot.world_from_view(),
        shader: None,
        params: MaterialParams {
            tint,
            unlit: true,
            transparent,
            ..Default::default()
        },
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    }
}

/// Mean and largest difference of two images over the pixels, in luminance.
pub(super) fn error(a: &HdrImage, b: &HdrImage) -> (f64, f64) {
    assert_eq!(a.size, b.size);
    let mut sum = 0.0;
    let mut worst = 0.0f64;
    for (p, q) in a.pixels.iter().zip(&b.pixels) {
        let difference = (luma(rgb(*p)) - luma(rgb(*q))).abs();
        sum += difference;
        worst = worst.max(difference);
    }
    (sum / a.pixels.len() as f64, worst)
}
