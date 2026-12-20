//! Native readbacks for post effects. Run ignored tests on a real adapter.

use anyhow::Context;
use engine_render_pipeline::*;
use engine_render_post_effects::*;
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Vec4};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

/// Test-rig errors; only the `PipelineFeature` impls return `anyhow::Result`.
type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

const RENDER: [u32; 2] = [65, 37];
const OUTPUT: [u32; 2] = [129, 55];

const SCENE_SHADER: &str = r#"
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
struct Pixel { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }
@fragment fn fs_main(@builtin(position) p: vec4<f32>) -> Pixel {
    var out: Pixel;
    if p.x < 32.0 {
        let green = select(0.0, 1.0, p.x >= 16.0 || i32(p.x) % 2 == 0);
        out.color = vec4<f32>(0.0, green, 0.0, 1.0);
        out.depth = 0.5;
    } else {
        let white = select(0.0, 1.0, i32(p.x) % 2 == 0);
        out.color = vec4<f32>(white, 0.0, 0.0, 1.0);
        out.depth = 0.8;
    }
    return out;
}
"#;

// An analytically defined step edge and a separate two-pixel stripe. The
// reference coverage is integrated on the CPU, independent of the AA kernel.
const AA_SCENE_SHADER: &str = r#"
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
struct Pixel { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }
@fragment fn fs_main(@builtin(position) p: vec4<f32>) -> Pixel {
    var out: Pixel;
    let diagonal = p.x >= 0.63 * p.y + 17.37;
    let detail = p.x >= 7.0 && p.x < 9.0 && p.y < 8.0;
    let sliver = p.x >= 4.4 && p.x < 5.2 && p.y >= 10.0 && p.y < 15.0;
    out.color = vec4<f32>(select(0.0, 1.0, diagonal || detail || sliver), 0.0, 0.0, 0.375);
    out.depth = 0.5;
    return out;
}
"#;

// Variants of `AA_SCENE_SHADER`, selected by `aa_mode` 2.. in order: the covered
// side is an HDR 8.0 instead of 1.0; a flat image; an edge below the contrast
// threshold (0.95 against 1.0); a saturated coloured highlight above 1.0
// (HDR_COLOUR) on black.
const HDR_COLOUR: [f32; 3] = [8.0, 1.0, 0.5];

fn aa_variant_shaders() -> [String; 4] {
    [
        AA_SCENE_SHADER.replace("select(0.0, 1.0,", "select(0.0, 8.0,"),
        AA_SCENE_SHADER.replace(
            "let diagonal = p.x >= 0.63 * p.y + 17.37;",
            "let diagonal = true;",
        ),
        AA_SCENE_SHADER.replace("select(0.0, 1.0,", "select(0.95, 1.0,"),
        AA_SCENE_SHADER.replace(
            "out.color = vec4<f32>(select(0.0, 1.0, diagonal || detail || sliver), 0.0, 0.0, 0.375);",
            "let k = select(0.0, 1.0, diagonal || detail || sliver);
    out.color = vec4<f32>(k * 8.0, k * 1.0, k * 0.5, 0.375);",
        ),
    ]
}

const MOTION_SHADER: &str = r#"
@group(0) @binding(0) var<uniform> mode: vec4<f32>;
@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let moving = mode.x > 1.5 || (mode.x > 0.5 && p.x >= 32.0);
    return vec4<f32>(select(0.0, 4.0, moving), 0.0, 0.0, 1.0);
}
"#;

fn pipeline(
    device: &wgpu::Device,
    shader: &str,
    format: wgpu::TextureFormat,
    depth: bool,
    bind: Option<&wgpu::BindGroupLayout>,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test source"),
        source: wgpu::ShaderSource::Wgsl(shader.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("test source"),
        bind_group_layouts: &bind.map(|b| vec![Some(b)]).unwrap_or_default(),
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("test source"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth.then_some(wgpu::DepthStencilState {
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
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

struct SceneProducer {
    pipeline: Option<wgpu::RenderPipeline>,
    aa_pipeline: Option<wgpu::RenderPipeline>,
    aa_variants: Vec<wgpu::RenderPipeline>,
    aa_mode: Arc<AtomicU32>,
}

impl SceneProducer {
    fn new(aa_mode: Arc<AtomicU32>) -> Self {
        Self {
            pipeline: None,
            aa_pipeline: None,
            aa_variants: Vec::new(),
            aa_mode,
        }
    }
}

impl PipelineFeature for SceneProducer {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.scene", Stage::Opaque)
    }
    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> anyhow::Result<()> {
        self.pipeline = Some(pipeline(
            &setup.gpu.device,
            SCENE_SHADER,
            HDR_FORMAT,
            true,
            None,
        ));
        self.aa_pipeline = Some(pipeline(
            &setup.gpu.device,
            AA_SCENE_SHADER,
            HDR_FORMAT,
            true,
            None,
        ));
        self.aa_variants = aa_variant_shaders()
            .iter()
            .map(|shader| pipeline(&setup.gpu.device, shader, HDR_FORMAT, true, None))
            .collect();
        Ok(())
    }
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> anyhow::Result<()> {
        let mut pass = ctx.scene_pass("test scene depth and colour")?;
        let mode = self.aa_mode.load(Ordering::Relaxed) as usize;
        let selected = match mode {
            0 => self.pipeline.as_ref(),
            1 => self.aa_pipeline.as_ref(),
            _ => self.aa_variants.get(mode - 2),
        };
        pass.set_pipeline(selected.context("scene pipeline")?);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

struct MotionProducer {
    mode: Arc<AtomicU32>,
    layout: Option<wgpu::BindGroupLayout>,
    pipeline: Option<wgpu::RenderPipeline>,
}

impl MotionProducer {
    fn new(mode: Arc<AtomicU32>) -> Self {
        Self {
            mode,
            layout: None,
            pipeline: None,
        }
    }
}

impl PipelineFeature for MotionProducer {
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new("test.motion", Stage::Prepass)
            .after(names::MOTION)
            .needs(FeatureNeeds {
                motion: true,
                ..Default::default()
            })
    }
    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> anyhow::Result<()> {
        let device = &setup.gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("test motion mode"),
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
        self.pipeline = Some(pipeline(
            device,
            MOTION_SHADER,
            MOTION_FORMAT,
            false,
            Some(&layout),
        ));
        self.layout = Some(layout);
        Ok(())
    }
    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> anyhow::Result<()> {
        let mode = self.mode.load(Ordering::Relaxed) as f32;
        let buffer = ctx.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test motion mode"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.gpu
            .queue
            .write_buffer(&buffer, 0, bytemuck::cast_slice(&[mode, 0.0, 0.0, 0.0]));
        let bind = ctx
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("test motion mode"),
                layout: self.layout.as_ref().context("motion layout")?,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
        let target = ctx.motion().context("motion target")?.view.clone();
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test motion vectors"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(self.pipeline.as_ref().context("motion pipeline")?);
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

struct Rig {
    gpu: GpuContext,
    scene: ScenePipeline,
    controls: PostEffects,
    motion_mode: Arc<AtomicU32>,
    aa_mode: Arc<AtomicU32>,
}

impl Rig {
    fn new() -> Result<Self> {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
        eprintln!("adapter: {}", gpu.adapter.get_info().name);
        let mut scene = ScenePipeline::new(gpu.clone())?;
        let controls = PostEffects::default();
        let motion_mode = Arc::new(AtomicU32::new(0));
        let aa_mode = Arc::new(AtomicU32::new(0));
        scene.register(MotionProducer::new(motion_mode.clone()))?;
        scene.register(SceneProducer::new(aa_mode.clone()))?;
        scene.register(DepthOfFieldFeature::new(controls.clone()))?;
        scene.register(MotionBlurFeature::new(controls.clone()))?;
        scene.register(SpatialAaFeature::new(controls.clone()))?;
        Ok(Self {
            gpu,
            scene,
            controls,
            motion_mode,
            aa_mode,
        })
    }

    fn frame(
        &mut self,
        id: ViewId,
        render: [u32; 2],
        output: [u32; 2],
        projection: Mat4,
        effects: Effects,
    ) -> Result<HdrImage> {
        let Effects {
            dof,
            motion,
            reset,
            upscale,
        } = effects;
        let mut view = ViewData::new(id, Mat4::IDENTITY, projection, render, output)?;
        view.features.set(DOF_FEATURE, dof);
        view.features.set(MOTION_BLUR_FEATURE, motion);
        view.features
            .set(SPATIAL_AA_FEATURE, self.controls.spatial_aa(id)?.is_some());
        view.features.set(names::UPSCALE, upscale);
        view.reset_history = reset;
        let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test output"),
            size: wgpu::Extent3d {
                width: output[0],
                height: output[1],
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
            size: output,
            viewport: Viewport::full(output),
        };
        self.scene.render_view(
            &SceneFrame {
                view: &view,
                meshes: &[],
                lights: &LightList::default(),
                world: None,
            },
            &target,
            &mut NoHost,
        )?;
        self.gpu.check_errors()?;
        self.scene.read_hdr(id)
    }
}

/// Which effects a test frame enables, and whether it resets history.
#[derive(Clone, Copy)]
struct Effects {
    dof: bool,
    motion: bool,
    reset: bool,
    upscale: bool,
}

/// No post effects, with the built-in upscale.
const PLAIN: Effects = Effects {
    dof: false,
    motion: false,
    reset: false,
    upscale: true,
};

fn diagonal_coverage(x: u32, y: u32) -> f32 {
    let mut covered = 0;
    for sy in 0..16 {
        for sx in 0..16 {
            let fx = x as f32 + (sx as f32 + 0.5) / 16.0;
            let fy = y as f32 + (sy as f32 + 0.5) / 16.0;
            covered += u32::from(fx >= 0.63 * fy + 17.37);
        }
    }
    covered as f32 / 256.0
}

#[test]
#[ignore = "requires a GPU adapter"]
fn spatial_aa_tracks_supersampled_diagonal_without_erasing_detail() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.aa_mode.store(1, Ordering::Relaxed);
    let id = ViewId(41);
    let size = [65, 43];
    let projection = perspective(size[0] as f32 / size[1] as f32);
    let plain = rig.frame(id, size, size, projection, PLAIN)?;
    rig.controls
        .set_spatial_aa(id, Some(SpatialAaSettings::default()))?;
    let aa = rig.frame(id, size, size, projection, PLAIN)?;
    let mut plain_error = 0.0;
    let mut aa_error = 0.0;
    for y in 9..40 {
        for x in 10..55 {
            let truth = diagonal_coverage(x, y);
            plain_error += (plain.pixel(x, y)[0] - truth).powi(2);
            aa_error += (aa.pixel(x, y)[0] - truth).powi(2);
            assert!((aa.pixel(x, y)[3] - plain.pixel(x, y)[3]).abs() < 0.002);
        }
    }
    assert!(
        aa_error < plain_error,
        "edge filter did not approach independent supersampled coverage: {aa_error} >= {plain_error}"
    );
    assert!(
        close(aa.pixel(2, 20), plain.pixel(2, 20), 0.002),
        "flat background changed"
    );
    assert!(
        close(aa.pixel(58, 20), plain.pixel(58, 20), 0.002),
        "flat foreground changed"
    );
    assert!(
        aa.pixel(7, 3)[0] > 0.8 && aa.pixel(8, 3)[0] > 0.8,
        "two-pixel detail erased"
    );
    assert!(aa.pixel(4, 12)[0] > 0.5, "sampled subpixel sliver erased");

    let other = rig.frame(ViewId(42), size, size, projection, PLAIN)?;
    assert!(
        close(other.pixel(28, 17), plain.pixel(28, 17), 0.002),
        "per-view settings leaked"
    );
    rig.controls.set_spatial_aa(id, None)?;
    let disabled = rig.frame(id, size, size, projection, PLAIN)?;
    assert!(close(disabled.pixel(28, 17), plain.pixel(28, 17), 0.002));
    Ok(())
}

/// Values up to 1.0 blend linearly; the part above 1.0 is mixed in a compressed
/// domain so a very bright side does not dominate every partially covered pixel
/// once a tonemap is applied. See the measurement comment below.
#[test]
#[ignore = "requires a GPU adapter"]
fn spatial_aa_blends_bright_hdr_edges_in_a_display_compressed_domain() -> Result<()> {
    // Reinhard stands in for the display operator applied after PostProcess.
    let display = |value: f32| value / (1.0 + value);
    let mut rig = Rig::new()?;
    rig.aa_mode.store(2, Ordering::Relaxed);
    let id = ViewId(44);
    let size = [65, 43];
    let projection = perspective(size[0] as f32 / size[1] as f32);
    let plain = rig.frame(id, size, size, projection, PLAIN)?;
    rig.controls
        .set_spatial_aa(id, Some(SpatialAaSettings::default()))?;
    let aa = rig.frame(id, size, size, projection, PLAIN)?;
    let mut plain_error = 0.0;
    let mut aa_error = 0.0;
    for y in 9..40 {
        for x in 10..55 {
            let truth = diagonal_coverage(x, y) * display(8.0);
            plain_error += (display(plain.pixel(x, y)[0]) - truth).powi(2);
            aa_error += (display(aa.pixel(x, y)[0]) - truth).powi(2);
        }
    }
    eprintln!("bright HDR edge display-space error: plain {plain_error} aa {aa_error}");
    // Measured on the RTX 5080: blending in linear HDR gave 4.73 (worse than
    // the unfiltered 2.14 because the 8.0 side dominates every mixed pixel).
    // The compressed-domain mix plus the strength guard must never be worse
    // than the unfiltered image.
    assert!(
        aa_error <= plain_error,
        "bright HDR edge is worse than unfiltered: aa {aa_error} > plain {plain_error}"
    );
    for y in 0..size[1] {
        for x in 0..size[0] {
            let value = aa.pixel(x, y)[0];
            assert!(
                value.is_finite() && (-1e-4..=8.0 + 1e-3).contains(&value),
                "pixel ({x}, {y}) left the source range: {value}"
            );
        }
    }
    assert!(close(aa.pixel(2, 20), plain.pixel(2, 20), 0.002));
    assert!(close(aa.pixel(58, 20), plain.pixel(58, 20), 0.002));
    Ok(())
}

/// A saturated highlight above 1.0 against black: every filtered pixel is a
/// scalar multiple of the highlight colour (hue preserved) and the per-channel
/// display-space error is no worse than the unfiltered image.
#[test]
#[ignore = "requires a GPU adapter"]
fn spatial_aa_keeps_hue_and_error_bound_on_coloured_hdr_edges() -> Result<()> {
    let display = |value: f32| value / (1.0 + value);
    let mut rig = Rig::new()?;
    rig.aa_mode.store(5, Ordering::Relaxed);
    let id = ViewId(46);
    let size = [65, 43];
    let projection = perspective(size[0] as f32 / size[1] as f32);
    let plain = rig.frame(id, size, size, projection, PLAIN)?;
    rig.controls
        .set_spatial_aa(id, Some(SpatialAaSettings::default()))?;
    let aa = rig.frame(id, size, size, projection, PLAIN)?;
    let mut plain_error = 0.0;
    let mut aa_error = 0.0;
    let mut filtered = 0;
    for y in 9..40 {
        for x in 10..55 {
            let coverage = diagonal_coverage(x, y);
            let pixel = aa.pixel(x, y);
            for channel in 0..3 {
                let truth = coverage * display(HDR_COLOUR[channel]);
                plain_error += (display(plain.pixel(x, y)[channel]) - truth).powi(2);
                aa_error += (display(pixel[channel]) - truth).powi(2);
            }
            if pixel[0] > 0.05 && (pixel[0] - plain.pixel(x, y)[0]).abs() > 1e-3 {
                filtered += 1;
                for channel in 1..3 {
                    let expected = HDR_COLOUR[channel] / HDR_COLOUR[0];
                    let ratio = pixel[channel] / pixel[0];
                    assert!(
                        (ratio - expected).abs() < 0.01,
                        "hue shifted at ({x}, {y}) channel {channel}: {ratio} vs {expected}"
                    );
                }
            }
        }
    }
    eprintln!("coloured HDR edge display-space error: plain {plain_error} aa {aa_error}");
    assert!(filtered > 10, "the filter changed only {filtered} pixels");
    assert!(
        aa_error <= plain_error,
        "coloured HDR edge is worse than unfiltered: aa {aa_error} > plain {plain_error}"
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn spatial_aa_off_has_two_colours_and_flat_or_low_contrast_images_are_identity() -> Result<()> {
    let mut rig = Rig::new()?;
    let size = [65, 43];
    let projection = perspective(size[0] as f32 / size[1] as f32);
    let id = ViewId(45);
    // Hard edge: AA off shows exactly the two source colours; AA on adds
    // intermediate edge pixels and nothing else changes away from the edge.
    rig.aa_mode.store(3, Ordering::Relaxed);
    let flat = rig.frame(id, size, size, projection, PLAIN)?;
    rig.aa_mode.store(1, Ordering::Relaxed);
    let plain = rig.frame(id, size, size, projection, PLAIN)?;
    let mut colours: Vec<u32> = (0..size[1])
        .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
        .map(|(x, y)| plain.pixel(x, y)[0].to_bits())
        .collect();
    colours.sort_unstable();
    colours.dedup();
    assert_eq!(
        colours.len(),
        2,
        "AA off must contain the two source colours only"
    );
    rig.controls
        .set_spatial_aa(id, Some(SpatialAaSettings::default()))?;
    let aa = rig.frame(id, size, size, projection, PLAIN)?;
    let intermediate = (0..size[1])
        .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let red = aa.pixel(x, y)[0];
            red > 0.02 && red < 0.98
        })
        .count();
    assert!(
        intermediate >= 20,
        "AA on produced {intermediate} intermediate pixels"
    );
    // A flat image has no contrast anywhere.
    rig.aa_mode.store(3, Ordering::Relaxed);
    let flat_aa = rig.frame(id, size, size, projection, PLAIN)?;
    for y in 0..size[1] {
        for x in 0..size[0] {
            assert!(
                close(flat_aa.pixel(x, y), flat.pixel(x, y), 1.0 / 255.0),
                "flat pixel ({x}, {y}) changed"
            );
        }
    }
    // An edge under the relative luma threshold is left untouched.
    rig.aa_mode.store(4, Ordering::Relaxed);
    let low_aa = rig.frame(id, size, size, projection, PLAIN)?;
    rig.controls.set_spatial_aa(id, None)?;
    let low_plain = rig.frame(id, size, size, projection, PLAIN)?;
    for y in 0..size[1] {
        for x in 0..size[0] {
            assert!(
                close(low_aa.pixel(x, y), low_plain.pixel(x, y), 1.0 / 255.0),
                "low-contrast pixel ({x}, {y}) changed"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn spatial_aa_handles_odd_and_single_pixel_sizes_without_upscale() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.aa_mode.store(1, Ordering::Relaxed);
    let id = ViewId(43);
    rig.controls
        .set_spatial_aa(id, Some(SpatialAaSettings::default()))?;
    for (render, output) in [([31, 17], [63, 35]), ([1, 17], [3, 35]), ([31, 1], [63, 3])] {
        let image = rig.frame(
            id,
            render,
            output,
            perspective(render[0] as f32 / render[1] as f32),
            Effects {
                upscale: false,
                ..PLAIN
            },
        )?;
        assert_eq!(image.size, output);
        for y in 0..output[1] {
            for x in 0..output[0] {
                assert!(image.pixel(x, y).iter().all(|value| value.is_finite()));
            }
        }
        if render[0] > 1 && render[1] > 1 {
            assert!(
                image.pixel(output[0] - 2, output[1] / 2)[0] > 0.8,
                "right edge was cropped or black"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn effects_expand_render_sized_hdr_when_upscale_is_disabled() -> Result<()> {
    let mut rig = Rig::new()?;
    let id = ViewId(30);
    let projection = perspective(RENDER[0] as f32 / RENDER[1] as f32);
    let focus = distance_for_depth(projection, 0.5);
    let far = distance_for_depth(projection, 0.8);
    rig.controls.set_dof(
        id,
        Some(DepthOfFieldSettings {
            focus_distance: focus,
            focus_range: (far - focus) * 0.25,
            max_radius_pixels: 6.0,
            edge_tolerance: (far - focus) * 0.2,
        }),
    )?;
    rig.controls
        .set_motion_blur(id, Some(MotionBlurSettings::default()))?;
    let source = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            upscale: false,
            ..PLAIN
        },
    )?;
    assert_eq!(source.size, RENDER);
    let dof = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            dof: true,
            upscale: false,
            ..PLAIN
        },
    )?;
    assert_eq!(dof.size, OUTPUT);
    assert!(
        dof.pixel(120, 27)[0] > 0.05,
        "right side was cropped or black"
    );
    assert!(dof.pixel(32, 27)[1] > 0.95, "left foreground lost colour");
    // Zero vectors and a camera reset still copy from the correct render-size
    // texel into the output-size post destination.
    rig.motion_mode.store(0, Ordering::Relaxed);
    let zero = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            upscale: false,
            ..PLAIN
        },
    )?;
    assert_eq!(zero.size, OUTPUT);
    assert!(close(zero.pixel(120, 27), source.pixel(60, 18), 0.02));
    rig.motion_mode.store(1, Ordering::Relaxed);
    let cut = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            reset: true,
            upscale: false,
            ..PLAIN
        },
    )?;
    assert!(close(cut.pixel(120, 27), source.pixel(60, 18), 0.02));
    let moving = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            upscale: false,
            ..PLAIN
        },
    )?;
    assert!(maximum_channel_change(&moving, &zero, 85, 110, 27, 0) > 0.1);
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn bilinear_upscale_halo_is_not_attributed_to_dof_gather() -> Result<()> {
    let mut rig = Rig::new()?;
    let id = ViewId(31);
    let projection = perspective(RENDER[0] as f32 / RENDER[1] as f32);
    let focus = distance_for_depth(projection, 0.5);
    let far = distance_for_depth(projection, 0.8);
    rig.controls.set_dof(
        id,
        Some(DepthOfFieldSettings {
            focus_distance: focus,
            focus_range: (far - focus) * 0.25,
            max_radius_pixels: 6.0,
            edge_tolerance: (far - focus) * 0.2,
        }),
    )?;
    let baseline = rig.frame(id, RENDER, OUTPUT, projection, PLAIN)?;
    let effected = rig.frame(
        id,
        RENDER,
        OUTPUT,
        projection,
        Effects { dof: true, ..PLAIN },
    )?;
    // Output x=63 samples between the green foreground texel 31 and red
    // background texel 32 in the bilinear upscale. The centre is focused;
    // DOF leaves that pre-existing red component unchanged.
    assert!(baseline.pixel(63, 27)[0] > 0.1);
    assert!(close(effected.pixel(63, 27), baseline.pixel(63, 27), 0.02));
    assert!(effected.pixel(65, 27)[1] <= baseline.pixel(65, 27)[1] + 0.02);
    Ok(())
}

fn perspective(aspect: f32) -> Mat4 {
    glam::camera::rh::proj::directx::perspective(1.0, aspect, 0.1, 100.0)
}

fn distance_for_depth(projection: Mat4, depth: f32) -> f32 {
    let view = projection.inverse() * Vec4::new(0.0, 0.0, depth, 1.0);
    (view.z / view.w).abs()
}

fn close(a: [f32; 4], b: [f32; 4], tolerance: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < tolerance)
}

fn maximum_channel_change(
    a: &HdrImage,
    b: &HdrImage,
    start: u32,
    end: u32,
    y: u32,
    channel: usize,
) -> f32 {
    (start..end)
        .map(|x| (a.pixel(x, y)[channel] - b.pixel(x, y)[channel]).abs())
        .fold(0.0, f32::max)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn depth_focus_occlusion_projection_and_views() -> Result<()> {
    let mut rig = Rig::new()?;
    for (index, projection) in [
        perspective(RENDER[0] as f32 / RENDER[1] as f32),
        glam::camera::rh::proj::directx::orthographic(-1.0, 1.0, -1.0, 1.0, 0.1, 100.0),
    ]
    .into_iter()
    .enumerate()
    {
        let id = ViewId(index as u64 + 10);
        let baseline = rig.frame(id, RENDER, RENDER, projection, PLAIN)?;
        let focus = distance_for_depth(projection, 0.5);
        let far = distance_for_depth(projection, 0.8);
        rig.controls.set_dof(
            id,
            Some(DepthOfFieldSettings {
                focus_distance: focus,
                focus_range: (far - focus) * 0.25,
                max_radius_pixels: 6.0,
                edge_tolerance: (far - focus) * 0.2,
            }),
        )?;
        let blurred = rig.frame(
            id,
            RENDER,
            RENDER,
            projection,
            Effects { dof: true, ..PLAIN },
        )?;
        assert!(
            close(blurred.pixel(12, 18), baseline.pixel(12, 18), 0.02),
            "focused surface changed"
        );
        assert!(
            close(blurred.pixel(30, 18), baseline.pixel(30, 18), 0.02),
            "foreground edge leaked"
        );
        assert!(
            (blurred.pixel(48, 18)[0] - baseline.pixel(48, 18)[0]).abs() > 0.2,
            "far stripes did not blur"
        );
        assert!(
            blurred.pixel(34, 18)[1] < 0.02,
            "background edge received green foreground"
        );
        let disabled = rig.frame(id, RENDER, RENDER, projection, PLAIN)?;
        assert!(close(disabled.pixel(48, 18), baseline.pixel(48, 18), 0.02));
    }
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn motion_scaling_reset_zero_resize_and_order() -> Result<()> {
    let mut rig = Rig::new()?;
    let projection = perspective(RENDER[0] as f32 / RENDER[1] as f32);
    let a = ViewId(20);
    let b = ViewId(21);
    rig.controls.set_motion_blur(
        a,
        Some(MotionBlurSettings {
            shutter_scale: 1.0,
            max_radius_pixels: 12.0,
            edge_tolerance: 10.0,
        }),
    )?;
    rig.controls.set_dof(
        a,
        Some(DepthOfFieldSettings {
            focus_distance: distance_for_depth(projection, 0.5),
            focus_range: 0.05,
            max_radius_pixels: 3.0,
            edge_tolerance: 0.01,
        }),
    )?;
    let baseline = rig.frame(a, RENDER, OUTPUT, projection, PLAIN)?;
    rig.motion_mode.store(0, Ordering::Relaxed);
    let zero = rig.frame(
        a,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            ..PLAIN
        },
    )?;
    assert!(
        close(zero.pixel(95, 27), baseline.pixel(95, 27), 0.02),
        "zero motion did not copy source"
    );
    rig.motion_mode.store(1, Ordering::Relaxed);
    let vectors = rig.frame(
        a,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            ..PLAIN
        },
    )?;
    let produced = rig.scene.read_motion(a)?;
    assert!(
        (produced.pixel(48, 18)[0] - 4.0).abs() < 0.05,
        "prepass vector was not produced"
    );
    assert!(
        maximum_channel_change(&vectors, &baseline, 85, 110, 27, 0) > 0.1,
        "render-to-output scaled motion did not blur"
    );
    assert!(
        close(vectors.pixel(20, 27), baseline.pixel(20, 27), 0.02),
        "still object changed"
    );
    let cut = rig.frame(
        a,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            reset: true,
            ..PLAIN
        },
    )?;
    assert!(
        close(cut.pixel(95, 27), baseline.pixel(95, 27), 0.02),
        "camera reset did not copy source"
    );
    rig.motion_mode.store(2, Ordering::Relaxed);
    let camera = rig.frame(
        a,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            motion: true,
            ..PLAIN
        },
    )?;
    assert!(
        maximum_channel_change(&camera, &baseline, 10, 30, 27, 1) > 0.1,
        "camera-wide vectors did not blur foreground stripes"
    );
    let both = rig.frame(
        a,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            dof: true,
            motion: true,
            ..PLAIN
        },
    )?;
    assert!(
        both.pixel(95, 27)[0].is_finite(),
        "ordered effects produced invalid HDR"
    );
    let other = rig.frame(
        b,
        RENDER,
        OUTPUT,
        projection,
        Effects {
            dof: true,
            motion: true,
            ..PLAIN
        },
    )?;
    assert!(
        close(other.pixel(95, 27), baseline.pixel(95, 27), 0.02),
        "unconfigured view changed"
    );
    let resized = rig.frame(
        a,
        [67, 39],
        [131, 57],
        projection,
        Effects {
            motion: true,
            ..PLAIN
        },
    )?;
    assert_eq!(resized.size, [131, 57]);
    assert!(resized.pixel(100, 28)[0].is_finite());
    Ok(())
}
