//! The GPU side of scene-depth collisions: the depth a view was drawn with, kept
//! until the next tick, and the `collide` pass of `particles_collide.wgsl`.

use super::ParticleCollision;
use super::bindings::{storage_entry, texture_entry, uniform_entry};
use super::order::origin_shift;
use crate::context::FeatureSetup;
use crate::error::Result;
use crate::shader::{PARTICLES_COLLIDE_WGSL, validate_wgsl};
use crate::view::{ViewData, ViewId};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};

/// The parameters of one emitter's `collide` pass (`Collider` in
/// `particles_collide.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub(super) struct ColliderUniform {
    /// View-projection of the depth, for positions relative to the tick's origin.
    pub clip_from_world: [[f32; 4]; 4],
    /// Its inverse.
    pub world_from_clip: [[f32; 4]; 4],
    /// x contact radius, y bounce, z friction, w surface thickness.
    pub response: [f32; 4],
    /// x dt.
    pub tick: [f32; 4],
}

/// Bytes of [`ColliderUniform`].
pub(super) const COLLIDER_BYTES: u64 = std::mem::size_of::<ColliderUniform>() as u64;

/// The scene depth of the last view that drew particles and the camera it was
/// rendered with.
pub(super) struct DepthCapture {
    /// The view that rendered it.
    pub view: ViewId,
    depth: wgpu::TextureView,
    clip_from_world: Mat4,
    /// Absolute position of the local origin the view was relative to.
    origin: [f64; 3],
}

impl DepthCapture {
    pub fn new(view: &ViewData, depth: wgpu::TextureView, origin: [f64; 3]) -> Self {
        Self {
            view: view.id,
            depth,
            clip_from_world: view.jittered_clip_from_world(),
            origin,
        }
    }

    /// The depth for positions relative to `origin`; `None` if its matrices are not
    /// finite there.
    pub fn relative_to(&self, origin: [f64; 3]) -> Option<SceneDepth> {
        let (clip_from_world, world_from_clip) =
            rebased_clip(self.clip_from_world, self.origin, origin)?;
        Some(SceneDepth {
            depth: self.depth.clone(),
            clip_from_world,
            world_from_clip,
        })
    }
}

/// `clip_from_world`, captured relative to the local origin `captured`, and its
/// inverse for positions relative to `origin`; `None` unless both are finite.
pub(super) fn rebased_clip(
    clip_from_world: Mat4,
    captured: [f64; 3],
    origin: [f64; 3],
) -> Option<(Mat4, Mat4)> {
    // What the pools were moved by since the capture.
    let shift = origin_shift(captured, origin).unwrap_or(Vec3::ZERO);
    let clip = clip_from_world * Mat4::from_translation(-shift);
    let world = Mat4::from_translation(shift) * clip_from_world.inverse();
    (clip.is_finite() && world.is_finite()).then_some((clip, world))
}

/// A [`DepthCapture`] in the local frame of a tick.
pub(super) struct SceneDepth {
    depth: wgpu::TextureView,
    clip_from_world: Mat4,
    world_from_clip: Mat4,
}

impl SceneDepth {
    /// The uniform of a `dt`-second tick of an emitter that collides as `collision`.
    pub fn uniform(&self, collision: &ParticleCollision, dt: f32) -> ColliderUniform {
        ColliderUniform {
            clip_from_world: self.clip_from_world.to_cols_array_2d(),
            world_from_clip: self.world_from_clip.to_cols_array_2d(),
            response: [
                collision.radius,
                collision.bounce,
                collision.friction,
                collision.thickness,
            ],
            tick: [dt, 0.0, 0.0, 0.0],
        }
    }
}

/// The `collide` pipeline, shared by all emitters.
pub(super) struct Collide {
    layout: wgpu::BindGroupLayout,
    pub pipeline: wgpu::ComputePipeline,
}

impl Collide {
    pub fn new(setup: &FeatureSetup<'_>) -> Result<Self> {
        let device = &setup.gpu.device;
        let source = setup.composer.compose(PARTICLES_COLLIDE_WGSL)?;
        validate_wgsl(&source)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("engine particles collide"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let compute = wgpu::ShaderStages::COMPUTE;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("engine particles collide"),
            entries: &[
                uniform_entry(0, compute, COLLIDER_BYTES, false),
                storage_entry(1, compute, false),
                texture_entry(2, compute, wgpu::TextureSampleType::Depth),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine particles collide"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("collide"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("collide"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self { layout, pipeline })
    }

    /// The group of the emitter with the `collider` uniform and the pool `particles`.
    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        collider: &wgpu::Buffer,
        particles: &wgpu::Buffer,
        scene: &SceneDepth,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("engine particles collide"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: collider.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: particles.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&scene.depth),
                },
            ],
        })
    }
}
