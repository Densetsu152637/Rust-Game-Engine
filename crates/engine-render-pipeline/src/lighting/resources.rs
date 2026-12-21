//! GPU resources of one view's lighting: the shadow atlas, growable
//! storage buffers and the cluster statistics readback.

use crate::targets::DEPTH_FORMAT;
use std::sync::Arc;
use std::sync::atomic::AtomicU8;

pub(crate) struct Atlas {
    pub page_size: u32,
    pub layers: u32,
    pub(super) array_view: wgpu::TextureView,
    pub layer_views: Vec<wgpu::TextureView>,
}

impl Atlas {
    pub(super) fn new(device: &wgpu::Device, page_size: u32, layers: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("engine shadow atlas"),
            size: wgpu::Extent3d {
                width: page_size,
                height: page_size,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let array_view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layer_views = (0..layers)
            .map(|layer| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self {
            page_size,
            layers,
            array_view,
            layer_views,
        }
    }
}

pub(super) struct GrowBuffer {
    pub(super) buffer: wgpu::Buffer,
    capacity: u64,
}

impl GrowBuffer {
    pub(super) fn new(device: &wgpu::Device, label: &str, capacity: u64) -> Self {
        Self {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: capacity,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            capacity,
        }
    }

    /// Write `bytes`, growing first; `true` when the buffer was replaced.
    pub(super) fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        bytes: &[u8],
    ) -> bool {
        let grown = self.capacity < bytes.len() as u64;
        if grown {
            *self = Self::new(device, label, (bytes.len() as u64).next_power_of_two());
        }
        queue.write_buffer(&self.buffer, 0, bytes);
        grown
    }
}

pub(super) const READBACK_IDLE: u8 = 0;
pub(super) const READBACK_PENDING: u8 = 1;
pub(super) const READBACK_READY: u8 = 2;
pub(super) const READBACK_FAILED: u8 = 3;

pub(super) struct Readback {
    pub(super) buffer: wgpu::Buffer,
    pub(super) state: Arc<AtomicU8>,
    /// A copy into `buffer` was encoded this frame.
    pub(super) encoded: bool,
    pub(super) timed: bool,
    pub(super) pending_timed: bool,
}
