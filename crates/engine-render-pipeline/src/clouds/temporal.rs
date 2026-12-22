//! Clouds at a reduced resolution: which pixels are marched, what the last frame left
//! and when it can be used (`clouds_temporal.wgsl`).
//!
//! Every frame marches one pixel of each block of [`CloudSettings::downscale`]² pixels,
//! a different one each time. The others take the clouds of the last frame from where
//! they were then, or interpolate the marched rays. A camera and clouds that stand still
//! show every pixel's own march after `downscale`² frames.
//!
//! The history of a view is a full-size image of its clouds without the scene. It starts
//! anew when [`Snapshot::continues`] says no and after a reset by the pipeline (a camera
//! cut, a resize, an aborted frame). A new history begins with the same pixel of the
//! block, so a sequence of frames always gives the same images.

use super::gpu::{PassInputs, draw, pass_bindings, pass_source};
use super::{CLOUDS_FEATURE, CloudFrame, CloudSettings, ViewId};
use crate::atmosphere::AtmosphereSettings;
use crate::atmosphere::gpu::{
    create_bind_group, create_layout, create_module, texture_binding, uniform_binding,
    uniform_buffer,
};
use crate::context::FeatureSetup;
use crate::error::{Context, Result};
use crate::targets::HDR_FORMAT;
use crate::view::ViewData;
use bytemuck::{Pod, Zeroable};
use engine_render_wgpu::GpuContext;
use glam::{DVec3, Mat3, Mat4};
use std::collections::HashMap;

/// Longest step of the scene clock that the history survives, in seconds.
pub const MAX_HISTORY_STEP: f64 = 1.0;
/// Farthest step of the camera that the history survives, in metres.
pub const MAX_HISTORY_MOVE: f64 = 100.0;
/// Smallest change of the floating origin that counts as a shift, in metres. Smaller
/// differences are the offsets of an XR eye or rounding.
const ORIGIN_SHIFT: f64 = 1.0;

/// Distance and end of the marched rays.
const RAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
/// Ends of the rays of the last frame.
const END_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

const TEMPORAL_WGSL: &str = include_str!("../wgsl/clouds_temporal.wgsl");

/// What the clouds of one frame were drawn from.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Snapshot {
    settings: CloudSettings,
    /// Its planet and air; the sunlight may change.
    atmosphere: Option<AtmosphereSettings>,
    /// Absolute camera position.
    camera: DVec3,
    /// The floating origin it includes.
    origin: DVec3,
    time: f64,
    /// Jittered clip space from a point relative to the camera, in world axes.
    clip_from_offset: Mat4,
}

impl Snapshot {
    fn new(frame: &CloudFrame, view: &ViewData) -> Self {
        let camera = DVec3::from(frame.camera_position);
        let rotation = Mat4::from_mat3(Mat3::from_mat4(view.world_from_view));
        Self {
            settings: frame.settings,
            atmosphere: frame.atmosphere.map(|atmosphere| atmosphere.settings),
            camera,
            origin: camera - view.camera_position().as_dvec3(),
            time: frame.time,
            clip_from_offset: view.jittered_clip_from_view() * rotation.inverse(),
        }
    }

    /// Whether the clouds of `last` can be carried over to this frame.
    ///
    /// Other settings are other clouds, also another wind: the noise lies where the wind
    /// has carried it since time zero. The clock may stand still but not run backwards
    /// or jump, and neither may the camera. A shift of the floating origin starts anew
    /// with everything else that is relative to it.
    fn continues(&self, last: &Self) -> bool {
        self.settings == last.settings
            && self.atmosphere == last.atmosphere
            && (0.0..=MAX_HISTORY_STEP).contains(&(self.time - last.time))
            && self.camera.distance(last.camera) <= MAX_HISTORY_MOVE
            && (self.origin - last.origin).abs().max_element() < ORIGIN_SHIFT
    }
}

/// The pixel of a block of `edge`² that frame `index` of a history marches, x and y. The
/// first four frames spread over the block; `edge`² frames visit every pixel once.
fn marched_pixel(index: u32, edge: u32) -> [u32; 2] {
    const ORDER: [[u32; 2]; 4] = [[0, 0], [1, 1], [1, 0], [0, 1]];
    let at = |index: u32| ORDER[(index % 4) as usize];
    match edge {
        4 => {
            let (coarse, fine) = (at(index), at(index / 4));
            [2 * coarse[0] + fine[0], 2 * coarse[1] + fine[1]]
        }
        2 => at(index),
        _ => [0, 0],
    }
}

/// `CloudTemporal` in `clouds_temporal.wgsl` (std140).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct TemporalUniform {
    previous_clip: [[f32; 4]; 4],
    drift: [f32; 4],
    shift: [f32; 4],
    block: [u32; 4],
}

impl TemporalUniform {
    /// Frame `index` of a history, after `last` unless it is the first one.
    fn new(now: &Snapshot, last: Option<&Snapshot>, index: u32) -> Self {
        let edge = now.settings.downscale;
        let [x, y] = if now.settings.temporal {
            marched_pixel(index, edge)
        } else {
            [edge / 2; 2]
        };
        let last_frame = last.unwrap_or(now);
        let shift = now.camera - last_frame.camera;
        let wind = DVec3::from(now.settings.wind.map(f64::from));
        let drift = shift - wind * (now.time - last_frame.time);
        let usable = if last.is_some() { 1.0 } else { 0.0 };
        Self {
            previous_clip: last_frame.clip_from_offset.to_cols_array_2d(),
            drift: drift.extend(usable).as_vec4().to_array(),
            shift: shift.extend(0.0).as_vec4().to_array(),
            block: [x, y, edge, 0],
        }
    }
}

/// The textures of one view.
struct Targets {
    size: [u32; 2],
    downscale: u32,
    /// Clouds and rays of the marched pixels.
    low: [wgpu::TextureView; 2],
    /// Clouds and ray ends of every pixel, of this frame and the last.
    history: [[wgpu::TextureView; 2]; 2],
}

impl Targets {
    fn new(device: &wgpu::Device, size: [u32; 2], downscale: u32) -> Self {
        let texture = |label: &str, [width, height]: [u32; 2], format| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let low = size.map(|pixels| pixels.div_ceil(downscale));
        let history = || {
            [
                texture("engine.clouds history", size, HDR_FORMAT),
                texture("engine.clouds history ends", size, END_FORMAT),
            ]
        };
        Self {
            size,
            downscale,
            low: [
                texture("engine.clouds marched", low, HDR_FORMAT),
                texture("engine.clouds marched rays", low, RAY_FORMAT),
            ],
            history: [history(), history()],
        }
    }
}

/// The clouds of one view across frames.
struct ViewClouds {
    targets: Targets,
    /// Which history the last frame wrote.
    written: usize,
    /// The last frame, unless the history was reset since.
    last: Option<Snapshot>,
    /// Frames since the history began.
    age: u32,
}

/// The reduced-resolution passes and their per-view state.
pub(super) struct Temporal {
    low_layout: wgpu::BindGroupLayout,
    low_pipeline: wgpu::RenderPipeline,
    resolve_layout: wgpu::BindGroupLayout,
    resolve_pipeline: wgpu::RenderPipeline,
    views: HashMap<ViewId, ViewClouds>,
}

/// The uncomposed WGSL of the two passes.
fn temporal_source() -> String {
    format!("{}\n{TEMPORAL_WGSL}", pass_source())
}

impl Temporal {
    pub(super) fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let device = &setup.gpu.device;
        let label = "engine.clouds reduced";
        let source = setup
            .composer
            .compose(&temporal_source())
            .context("composing the reduced engine.clouds")?;
        let module = create_module(device, label, source);
        let layout = |textures: usize| {
            let mut types = pass_bindings().to_vec();
            types.push(uniform_binding::<TemporalUniform>());
            types.extend(std::iter::repeat_n(texture_binding(false), textures));
            create_layout(device, label, wgpu::ShaderStages::FRAGMENT, &types)
        };
        // With the nine textures of the view group the resolve reads sixteen, the most
        // that wgpu's default limits allow.
        let (low_layout, resolve_layout) = (layout(0), layout(4));
        let pipeline = |entry, layout, formats: &[wgpu::TextureFormat]| {
            create_pipeline(
                device,
                &module,
                entry,
                [&setup.layouts.view, layout],
                formats,
            )
        };
        let low_pipeline = pipeline("fs_low", &low_layout, &[HDR_FORMAT, RAY_FORMAT]);
        let resolve_pipeline = pipeline(
            "fs_resolve",
            &resolve_layout,
            &[HDR_FORMAT, HDR_FORMAT, END_FORMAT],
        );
        Ok(Self {
            low_layout,
            low_pipeline,
            resolve_layout,
            resolve_pipeline,
            views: HashMap::new(),
        })
    }

    /// Do not use what the frames before drew in `view`.
    pub(super) fn reset(&mut self, view: ViewId) {
        if let Some(clouds) = self.views.get_mut(&view) {
            clouds.last = None;
        }
    }

    /// Free the textures of `view`.
    pub(super) fn release(&mut self, view: ViewId) {
        self.views.remove(&view);
    }

    /// Draw the clouds of `frame` over `inputs.scene` into `destination`.
    pub(super) fn encode(
        &mut self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        (view, view_group): (&ViewData, &wgpu::BindGroup),
        frame: &CloudFrame,
        inputs: &PassInputs<'_>,
        destination: &wgpu::TextureView,
    ) {
        let device = &gpu.device;
        let downscale = frame.settings.downscale;
        let new = || ViewClouds {
            targets: Targets::new(device, view.render_size, downscale),
            written: 0,
            last: None,
            age: 0,
        };
        let state = self.views.entry(view.id).or_insert_with(new);
        if state.targets.size != view.render_size || state.targets.downscale != downscale {
            *state = new();
        }
        let now = Snapshot::new(frame, view);
        let last = state
            .last
            .take()
            .filter(|last| now.settings.temporal && now.continues(last));
        state.age = if last.is_some() {
            state.age.wrapping_add(1)
        } else {
            0
        };
        let uniform = TemporalUniform::new(&now, last.as_ref(), state.age);
        let uniform = uniform_buffer(gpu, "engine.clouds temporal", &uniform);
        let low = &state.targets.low;
        let read = &state.targets.history[state.written];
        let written = 1 - state.written;
        let write = &state.targets.history[written];

        let mut resources = inputs.resources().to_vec();
        resources.push(uniform.as_entire_binding());
        let label = "engine.clouds marched";
        let bind = create_bind_group(device, label, &self.low_layout, &resources);
        draw(
            encoder,
            label,
            &self.low_pipeline,
            [view_group, &bind],
            &[&low[0], &low[1]],
        );
        resources
            .extend([&low[0], &low[1], &read[0], &read[1]].map(wgpu::BindingResource::TextureView));
        let bind = create_bind_group(device, CLOUDS_FEATURE, &self.resolve_layout, &resources);
        draw(
            encoder,
            CLOUDS_FEATURE,
            &self.resolve_pipeline,
            [view_group, &bind],
            &[destination, &write[0], &write[1]],
        );
        state.written = written;
        state.last = Some(now);
    }
}

/// A fullscreen pipeline with one target per format.
fn create_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
    groups: [&wgpu::BindGroupLayout; 2],
    formats: &[wgpu::TextureFormat],
) -> wgpu::RenderPipeline {
    let label = Some("engine.clouds reduced");
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label,
        bind_group_layouts: &groups.map(Some),
        immediate_size: 0,
    });
    let targets: Vec<_> = formats
        .iter()
        .map(|&format| {
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        })
        .collect();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

    fn settings() -> CloudSettings {
        CloudSettings {
            downscale: 2,
            wind: [10.0, 0.0, -4.0],
            ..Default::default()
        }
    }

    /// A frame and view with the camera at `local` from the floating `origin`.
    fn snapshot(settings: CloudSettings, origin: [f64; 3], local: Vec3, time: f64) -> Snapshot {
        let camera = crate::fog::absolute_position(origin, local.to_array());
        let frame = CloudFrame::new(settings, camera, time).unwrap();
        Snapshot::new(&frame, &view(local))
    }

    fn view(position: Vec3) -> ViewData {
        ViewData::new(
            ViewId::MAIN,
            Mat4::from_rotation_translation(Quat::from_rotation_y(0.4), position),
            glam::camera::rh::proj::directx::perspective(1.0, 1.5, 0.1, 1.0e5),
            [96, 64],
            [96, 64],
        )
        .unwrap()
    }

    #[test]
    fn the_passes_compose_and_the_uniform_has_the_rust_size() {
        let source = crate::ShaderComposer::new()
            .compose(&temporal_source())
            .unwrap();
        let module = crate::validate_wgsl(&source).unwrap();
        for entry in ["vs_main", "fs_main", "fs_low", "fs_resolve"] {
            assert!(module.entry_points.iter().any(|e| e.name == entry));
        }
        let span = module.types.iter().find_map(|(_, ty)| match ty.inner {
            naga::TypeInner::Struct { span, .. } if ty.name.as_deref() == Some("CloudTemporal") => {
                Some(span as usize)
            }
            _ => None,
        });
        assert_eq!(span, Some(std::mem::size_of::<TemporalUniform>()));
        let bindings = module
            .global_variables
            .iter()
            .filter(|(_, v)| v.binding.as_ref().is_some_and(|b| b.group == 1))
            .count();
        assert_eq!(bindings, 11, "as many as the layout of the resolve");
    }

    #[test]
    fn a_block_is_marched_completely_once_per_cycle() {
        for edge in [2u32, 4] {
            let cycle = edge * edge;
            let mut seen: Vec<_> = (0..cycle).map(|i| marched_pixel(i, edge)).collect();
            assert!(seen.iter().flatten().all(|v| *v < edge));
            assert_eq!(marched_pixel(cycle, edge), seen[0], "it repeats");
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), cycle as usize);
        }
        // Four frames reach every quarter of a block of sixteen.
        let mut quarters: Vec<_> = (0..4).map(|i| marched_pixel(i, 4).map(|v| v / 2)).collect();
        quarters.sort_unstable();
        quarters.dedup();
        assert_eq!(quarters.len(), 4);
    }

    #[test]
    fn a_moving_camera_and_a_paused_or_stepped_clock_keep_the_history() {
        let last = snapshot(settings(), [0.0; 3], Vec3::ZERO, 5.0);
        let at = |local: Vec3, time| snapshot(settings(), [0.0; 3], local, time);
        assert!(at(Vec3::ZERO, 5.0).continues(&last), "paused");
        assert!(at(Vec3::new(3.0, 1.0, -2.0), 5.016).continues(&last));
        assert!(
            at(Vec3::ZERO, 5.0 + MAX_HISTORY_STEP).continues(&last),
            "stepped"
        );
        // Turning the camera is reprojected.
        let mut turned = last;
        turned.clip_from_offset = Mat4::from_rotation_y(1.0);
        assert!(turned.continues(&last));
    }

    #[test]
    fn cuts_shifts_jumps_and_other_settings_drop_the_history() {
        let last = snapshot(settings(), [0.0; 3], Vec3::ZERO, 5.0);
        let at = |origin, local: Vec3, time| snapshot(settings(), origin, local, time);
        assert!(!at([0.0; 3], Vec3::ZERO, 4.9).continues(&last), "backwards");
        assert!(
            !at([0.0; 3], Vec3::ZERO, 6.5).continues(&last),
            "a jump in time"
        );
        assert!(
            !at([0.0; 3], Vec3::X * 101.0, 5.0).continues(&last),
            "a cut"
        );
        // The same absolute position from another floating origin.
        let shifted = at([512.0, 0.0, 0.0], Vec3::X * -512.0, 5.0);
        assert_eq!(shifted.camera, last.camera);
        assert!(!shifted.continues(&last), "an origin shift");
        // A far origin that stays does not matter.
        let far = [3.0e8, 0.0, -7.0e8];
        let here = at(far, Vec3::new(1.1, 2.0, 3.3), 5.0);
        assert!(at(far, Vec3::new(2.4, 2.0, 3.0), 5.02).continues(&here));

        let changes: [fn(&mut CloudSettings); 6] = [
            |s| s.coverage = 0.6,
            |s| s.wind[0] = 11.0,
            |s| s.erosion = 0.1,
            |s| s.weather = Some(Default::default()),
            |s| s.primary_steps = 47,
            |s| s.downscale = 4,
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let mut changed = settings();
            change(&mut changed);
            let now = snapshot(changed, [0.0; 3], Vec3::ZERO, 5.0);
            assert!(!now.continues(&last), "change {index}");
        }
        let mut air = last;
        air.atmosphere = Some(AtmosphereSettings::default());
        assert!(!air.continues(&last), "an atmosphere");
    }

    #[test]
    fn the_uniform_finds_a_drifting_cloud_in_the_last_frame() {
        let origin = [2.0e6, 0.0, -5.0e6];
        let last = snapshot(settings(), origin, Vec3::new(1.0, 2.0, 3.0), 5.0);
        let now = snapshot(settings(), origin, Vec3::new(9.0, 4.0, -7.0), 5.5);
        let uniform = TemporalUniform::new(&now, Some(&last), 1);
        assert_eq!(uniform.block, [1, 1, 2, 0]);
        assert_eq!(uniform.shift, [8.0, 2.0, -10.0, 0.0]);
        // Half a second of wind back from there.
        assert_eq!(uniform.drift, [3.0, 2.0, -8.0, 1.0]);
        // A cloud 300 m ahead of the last camera lands where that camera saw it.
        let view = view(Vec3::new(1.0, 2.0, 3.0));
        let before = Vec3::new(-100.0, 80.0, -250.0);
        let after = before + Vec3::new(5.0, 0.0, -2.0) - Vec3::new(8.0, 2.0, -10.0);
        let drift = Vec3::new(uniform.drift[0], uniform.drift[1], uniform.drift[2]);
        let clip = Mat4::from_cols_array_2d(&uniform.previous_clip) * (after + drift).extend(1.0);
        let want = view.jittered_clip_from_world() * (view.camera_position() + before).extend(1.0);
        assert!((clip - want).abs().max_element() < 1.0e-2, "{clip} {want}");

        // The first frame of a history has none to read and starts the cycle again.
        let first = TemporalUniform::new(&now, None, 0);
        assert_eq!((first.drift[3], first.block), (0.0, [0, 0, 2, 0]));
        // Without a history every frame marches the middle of the blocks.
        let mut still = now;
        still.settings.temporal = false;
        assert_eq!(TemporalUniform::new(&still, None, 0).block, [1, 1, 2, 0]);
    }
}
