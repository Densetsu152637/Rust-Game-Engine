//! The sky inputs of `engine::lighting` (`EngineSky` and its volume): what an
//! atmosphere writes in the Prepare stage and surfaces read when they are shaded.

use crate::targets::HDR_FORMAT;

/// Edge of every slice of the sky volume, in texels (`ENGINE_SKY_EDGE`).
pub(crate) const SKY_EDGE: u32 = 64;
/// Depth slices of aerial perspective; the volume holds them twice, for the
/// scattered light and the transmittance (`ENGINE_SKY_AERIAL_SLICES`).
pub(crate) const SKY_AERIAL_SLICES: u32 = 32;
/// Roughness levels of the reflected sky (`ENGINE_SKY_ROUGHNESS_SLICES`).
pub(crate) const SKY_ROUGHNESS_SLICES: u32 = 5;
/// Octahedral maps of the sky: the roughness levels and the diffuse one.
pub(crate) const SKY_MAP_SLICES: u32 = SKY_ROUGHNESS_SLICES + 1;
/// Size of the sky volume; its depth is `ENGINE_SKY_SLICES`.
pub(crate) const SKY_VOLUME_SIZE: [u32; 3] =
    [SKY_EDGE, SKY_EDGE, 2 * SKY_AERIAL_SLICES + SKY_MAP_SLICES];

/// `EngineSky` in `lighting.wgsl`; zero turns both parts off.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct SkyUniform {
    /// x: 1 when the sky lights surfaces.
    environment: [f32; 4],
    /// x: 1 when aerial perspective is available, y: distance scale, z: farthest
    /// scaled distance.
    aerial: [f32; 4],
    /// With aerial perspective, x: planet radius, y: camera altitude (metres).
    planet: [f32; 4],
}

/// Byte size of [`SkyUniform`].
pub(super) const SKY_UNIFORM_BYTES: u64 = std::mem::size_of::<SkyUniform>() as u64;

/// A sky volume, or the placeholder bound while a view has none.
pub(super) fn create_volume(
    device: &wgpu::Device,
    label: &str,
    [width, height, depth]: [u32; 3],
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: depth,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// The sky inputs of one view.
pub(super) struct ViewSky {
    pub(super) uniform: wgpu::Buffer,
    /// Allocated while an atmosphere feature that fills it runs in the view.
    pub(super) volume: Option<wgpu::TextureView>,
}

impl ViewSky {
    /// No sky: wgpu zeroes the new buffer.
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("engine sky"),
                size: SKY_UNIFORM_BYTES,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            volume: None,
        }
    }

    /// Turn both parts off until this frame's features fill them, and allocate
    /// or free the volume; `true` when the volume changed.
    pub(super) fn begin_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        used: bool,
    ) -> bool {
        if !used && self.volume.is_none() {
            return false;
        }
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&SkyUniform::default()));
        if used == self.volume.is_some() {
            return false;
        }
        self.volume = used.then(|| create_volume(device, "engine sky volume", SKY_VOLUME_SIZE));
        true
    }

    /// The octahedral maps are filled: light surfaces with them.
    pub(super) fn enable_environment(&self, queue: &wgpu::Queue) {
        let offset = std::mem::offset_of!(SkyUniform, environment) as u64;
        queue.write_buffer(
            &self.uniform,
            offset,
            bytemuck::bytes_of(&[1.0f32, 0.0, 0.0, 0.0]),
        );
    }

    /// The aerial slices are filled up to `reach` scaled metres, around a planet
    /// of `radius` seen from `altitude`.
    pub(super) fn enable_aerial(
        &self,
        queue: &wgpu::Queue,
        [scale, reach]: [f32; 2],
        [radius, altitude]: [f32; 2],
    ) {
        let offset = std::mem::offset_of!(SkyUniform, aerial) as u64;
        queue.write_buffer(
            &self.uniform,
            offset,
            bytemuck::bytes_of(&[[1.0f32, scale, reach, 0.0], [radius, altitude, 0.0, 0.0]]),
        );
    }
}
