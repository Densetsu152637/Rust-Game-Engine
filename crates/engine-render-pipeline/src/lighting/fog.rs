//! The fog inputs of `engine::fog`: what `engine.fog` writes in the OpaqueEffects
//! stage, and blended surfaces, water and screen-space reflections read.

use crate::fog::{FOG_VIEW_UNIFORM_BYTES, FogInputs, FogViewUniform};

/// The fog inputs of one view.
pub(super) struct ViewFog {
    pub(super) uniform: wgpu::Buffer,
    /// The froxel grid bound from the end of `engine.fog` to the next frame.
    pub(super) light: Option<wgpu::TextureView>,
    /// Whether the uniform holds a fog.
    published: bool,
}

impl ViewFog {
    /// No fog: wgpu zeroes the new buffer.
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("engine fog"),
                size: FOG_VIEW_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            light: None,
            published: false,
        }
    }

    /// Clear the fog of the last frame. `true` when the froxel grid was unbound, which
    /// `engine.fog` needs before it writes the grid again.
    pub(super) fn begin_frame(&mut self, queue: &wgpu::Queue) -> bool {
        if self.published {
            queue.write_buffer(
                &self.uniform,
                0,
                bytemuck::bytes_of(&FogViewUniform::none()),
            );
            self.published = false;
        }
        self.light.take().is_some()
    }

    /// Store this frame's fog; `true` when a froxel grid must be bound.
    pub(super) fn publish(&mut self, queue: &wgpu::Queue, inputs: FogInputs) -> bool {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&*inputs.uniform));
        self.published = true;
        self.light = inputs.light;
        self.light.is_some()
    }
}
