//! `engine.post` (PostProcess stage): auto-exposure, bloom, exposure and HDR
//! colour grading.

mod encode;

use super::{
    BLOOM_SLOT, Fullscreen, PostShared, STATE_BYTES, buffer_entry, dummy_texture,
    fullscreen_pipeline, mip_count, mip_size, module, pipeline_layout, texture_entry, uniform,
};
use crate::context::{FeatureContext, FeatureSetup};
use crate::error::{BoxResult, Context, Result};
use crate::feature::{FeatureDescriptor, PipelineFeature, Stage};
use crate::pipeline::names;
use crate::post::lut::Lut3d;
use crate::post::settings::{ExposureMode, MAX_BLOOM_MIPS, PostSettings};
use crate::shader::{POST_BLOOM_WGSL, POST_EXPOSURE_WGSL, POST_MAIN_WGSL, ShaderComposer};
use crate::targets::HDR_FORMAT;
use crate::view::{ViewData, ViewId};
use std::collections::HashMap;
use std::sync::Arc;

struct BloomChain {
    texture: wgpu::Texture,
    views: Vec<wgpu::TextureView>,
    base: [u32; 2],
    mips: u32,
}

impl BloomChain {
    fn new(device: &wgpu::Device, output: [u32; 2], mips: u32) -> Self {
        let base = mip_size(output, 1);
        let mips = mip_count(base, mips);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("engine bloom chain"),
            size: wgpu::Extent3d {
                width: base[0],
                height: base[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let views = (0..mips)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("engine bloom mip"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            texture,
            views,
            base,
            mips,
        }
    }
}

struct ViewPost {
    output: [u32; 2],
    bloom: Option<BloomChain>,
    state: wgpu::Buffer,
    histogram: wgpu::Buffer,
    expo_params: wgpu::Buffer,
    bloom_params: wgpu::Buffer,
    main_params: wgpu::Buffer,
    lut: Option<(Arc<Lut3d>, wgpu::TextureView)>,
}

impl ViewPost {
    fn new(device: &wgpu::Device, shared: &PostShared, view: ViewId) -> Self {
        let state = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine auto exposure state"),
            size: STATE_BYTES,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let histogram = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine auto exposure histogram"),
            size: 256,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine auto exposure readback"),
            size: STATE_BYTES,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        #[allow(clippy::expect_used)] // Invariant: no code panics while holding this lock.
        shared
            .readbacks
            .lock()
            .expect("post readbacks lock")
            .insert(view, readback);
        Self {
            output: [0, 0],
            bloom: None,
            state,
            histogram,
            expo_params: uniform(device, "engine auto exposure params", 48),
            bloom_params: uniform(
                device,
                "engine bloom params",
                BLOOM_SLOT * u64::from(MAX_BLOOM_MIPS) * 2,
            ),
            main_params: uniform(device, "engine post params", 16 * 9),
            lut: None,
        }
    }

    /// Fit the view's output size and bloom chain to this frame's settings.
    fn fit(&mut self, device: &wgpu::Device, settings: &PostSettings, output: [u32; 2]) {
        if self.output != output {
            self.output = output;
            self.bloom = None;
        }
        if wants_bloom(settings) {
            let rebuild = self
                .bloom
                .as_ref()
                .is_none_or(|chain| chain.mips != mip_count(chain.base, settings.bloom.mips));
            if rebuild {
                self.bloom = Some(BloomChain::new(device, output, settings.bloom.mips));
            }
        }
    }
}

/// Shared layouts, pipelines and placeholders of `engine.post`, built once in
/// `prepare`.
#[derive(Default)]
struct PostPipelines {
    histogram_pipeline: Option<wgpu::ComputePipeline>,
    reduce_pipeline: Option<wgpu::ComputePipeline>,
    expo_layout: Option<wgpu::BindGroupLayout>,
    bloom_layout: Option<wgpu::BindGroupLayout>,
    prefilter: Option<wgpu::RenderPipeline>,
    down: Option<wgpu::RenderPipeline>,
    up: Option<wgpu::RenderPipeline>,
    main_layout: Option<wgpu::BindGroupLayout>,
    main: Option<wgpu::RenderPipeline>,
    sampler: Option<wgpu::Sampler>,
    black: Option<wgpu::TextureView>,
    identity_lut: Option<wgpu::TextureView>,
}

/// `engine.post`: auto-exposure, bloom, exposure and HDR colour grading.
pub(crate) struct PostFeature {
    shared: Arc<PostShared>,
    views: HashMap<ViewId, ViewPost>,
    pipelines: PostPipelines,
}

impl PostFeature {
    pub fn new(shared: Arc<PostShared>) -> Self {
        Self {
            shared,
            views: HashMap::new(),
            pipelines: PostPipelines::default(),
        }
    }
}

/// One view's frame inputs shared by the post passes.
struct PostFrame<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    view: &'a ViewData,
    settings: &'a PostSettings,
    output: [u32; 2],
    /// The scene HDR colour the passes read.
    source: &'a wgpu::TextureView,
    /// The post-process output the main pass writes.
    destination: &'a wgpu::TextureView,
    sampler: &'a wgpu::Sampler,
}

fn wants_bloom(settings: &PostSettings) -> bool {
    settings.bloom.enabled && settings.bloom.intensity > 0.0
}

fn exposure_mode(settings: &PostSettings) -> f32 {
    match settings.exposure.mode {
        ExposureMode::Off => 0.0,
        ExposureMode::Manual => 1.0,
        ExposureMode::Auto => 2.0,
    }
}

impl PostPipelines {
    /// The auto-exposure layout and its histogram and reduce pipelines.
    fn prepare_exposure(&mut self, device: &wgpu::Device, composer: &ShaderComposer) -> Result<()> {
        let compute = wgpu::ShaderStages::COMPUTE;
        let sampled = wgpu::TextureViewDimension::D2;
        let expo_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine auto exposure"),
            entries: &[
                texture_entry(0, sampled, false, compute),
                buffer_entry(
                    1,
                    wgpu::BufferBindingType::Storage { read_only: false },
                    compute,
                ),
                buffer_entry(2, wgpu::BufferBindingType::Uniform, compute),
                buffer_entry(
                    3,
                    wgpu::BufferBindingType::Storage { read_only: false },
                    compute,
                ),
            ],
        });
        let expo_module = module(device, composer, "engine auto exposure", POST_EXPOSURE_WGSL)?;
        let compute_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(device, &expo_layout)),
                module: &expo_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        self.histogram_pipeline = Some(compute_pipeline("cs_histogram"));
        self.reduce_pipeline = Some(compute_pipeline("cs_reduce"));
        self.expo_layout = Some(expo_layout);
        Ok(())
    }

    /// The bloom layout and its prefilter, downsample and upsample pipelines.
    fn prepare_bloom(&mut self, device: &wgpu::Device, composer: &ShaderComposer) -> Result<()> {
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let sampled = wgpu::TextureViewDimension::D2;
        let bloom_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine bloom"),
            entries: &[
                texture_entry(0, sampled, true, fragment),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                buffer_entry(2, wgpu::BufferBindingType::Uniform, fragment),
                buffer_entry(
                    3,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    fragment,
                ),
            ],
        });
        let bloom_module = module(device, composer, "engine bloom", POST_BLOOM_WGSL)?;
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Constant,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let bloom_pipeline = |entry: &str, blend| {
            fullscreen_pipeline(
                device,
                Fullscreen {
                    label: entry,
                    layout: &bloom_layout,
                    module: &bloom_module,
                    fragment: entry,
                    format: HDR_FORMAT,
                    blend,
                },
            )
        };
        self.prefilter = Some(bloom_pipeline("fs_prefilter", None));
        self.down = Some(bloom_pipeline("fs_down", None));
        self.up = Some(bloom_pipeline("fs_up", Some(additive)));
        self.bloom_layout = Some(bloom_layout);
        Ok(())
    }

    /// The main post layout and pipeline, the sampler and the placeholders.
    fn prepare_main(&mut self, setup: &FeatureSetup<'_>) -> Result<()> {
        let device = &setup.gpu.device;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let sampled = wgpu::TextureViewDimension::D2;
        let main_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine post"),
            entries: &[
                texture_entry(0, sampled, false, fragment),
                texture_entry(1, sampled, true, fragment),
                texture_entry(2, wgpu::TextureViewDimension::D3, true, fragment),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                buffer_entry(4, wgpu::BufferBindingType::Uniform, fragment),
                buffer_entry(
                    5,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    fragment,
                ),
            ],
        });
        let main_module = module(device, setup.composer, "engine post", POST_MAIN_WGSL)?;
        self.main = Some(fullscreen_pipeline(
            device,
            Fullscreen {
                label: "engine post",
                layout: &main_layout,
                module: &main_module,
                fragment: "fs_main",
                format: HDR_FORMAT,
                blend: None,
            },
        ));
        self.main_layout = Some(main_layout);
        self.sampler = Some(device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("engine post sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        }));
        self.black = Some(dummy_texture(
            device,
            &setup.gpu.queue,
            wgpu::TextureDimension::D2,
        ));
        self.identity_lut = Some(dummy_texture(
            device,
            &setup.gpu.queue,
            wgpu::TextureDimension::D3,
        ));
        Ok(())
    }
}

impl PipelineFeature for PostFeature {
    fn forget_view(&mut self, view: ViewId) {
        self.views.remove(&view);
        #[allow(clippy::expect_used)] // Invariant: no code panics while holding this lock.
        self.shared
            .readbacks
            .lock()
            .expect("post readbacks lock")
            .remove(&view);
    }
    fn descriptor(&self) -> FeatureDescriptor {
        FeatureDescriptor::new(names::POST, Stage::PostProcess).disabled_by_default()
    }

    fn prepare(&mut self, setup: &FeatureSetup<'_>) -> BoxResult<()> {
        let device = &setup.gpu.device;
        self.pipelines.prepare_exposure(device, setup.composer)?;
        self.pipelines.prepare_bloom(device, setup.composer)?;
        self.pipelines.prepare_main(setup)?;
        Ok(())
    }

    fn encode(&mut self, ctx: &mut FeatureContext<'_>) -> BoxResult<()> {
        let Some(settings) = ctx.view.post.as_ref() else {
            return Ok(());
        };
        if !settings.needs_post_pass() {
            return Ok(());
        }
        let settings = settings.clone();
        settings.validate()?;
        let device = ctx.gpu.device.clone();
        let queue = ctx.gpu.queue.clone();
        let view: &ViewData = ctx.view;
        let output = view.output_size;
        let (source, destination) = ctx.post_process_io()?;
        let shared = self.shared.clone();
        let state = self
            .views
            .entry(view.id)
            .or_insert_with(|| ViewPost::new(&device, &shared, view.id));
        state.fit(&device, &settings, output);
        // Wanted mips can shrink below an existing chain; use what exists.
        let pipelines = &self.pipelines;
        let frame = PostFrame {
            device: &device,
            queue: &queue,
            view,
            settings: &settings,
            output,
            source: &source,
            destination: &destination,
            sampler: pipelines.sampler.as_ref().context("post sampler")?,
        };
        if settings.exposure.mode == ExposureMode::Auto {
            pipelines.encode_exposure(ctx.encoder, &frame, state, &shared)?;
        }
        let bloom_view = if wants_bloom(&settings) {
            pipelines.encode_bloom(ctx.encoder, &frame, state)?
        } else {
            pipelines.black.as_ref().context("placeholder")?.clone()
        };
        let lut_view = pipelines.lut_view(&frame, state);
        pipelines.encode_main(ctx.encoder, &frame, state, &bloom_view, &lut_view)?;
        Ok(())
    }
}
