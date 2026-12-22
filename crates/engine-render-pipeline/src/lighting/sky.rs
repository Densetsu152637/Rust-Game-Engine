//! The sky inputs of `engine::lighting` (`EngineSky`, its volume and the shadow map
//! of the clouds): what an atmosphere and the clouds write in the Prepare stage and
//! surfaces read when they are shaded.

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

/// Edge of the clouds' shadow map, in texels.
pub(crate) const CLOUD_SHADOW_EDGE: u32 = 512;

/// The sky inputs that features of a frame fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkyInputs {
    /// The sky volume of an atmosphere.
    pub atmosphere: bool,
    /// The shadow map of the clouds.
    pub cloud_shadows: bool,
}

/// How surfaces read the clouds' shadow map; the last fields of `EngineSky`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct CloudShadowLookup {
    /// `u` is the dot product of xyz with the offset from the camera, plus w.
    pub right: [f32; 4],
    /// The same for `v`.
    pub up: [f32; 4],
    /// xyz: direction toward the sun over the depth unit of the map, w: strength.
    pub sun: [f32; 4],
}

/// `EngineSky` in `lighting.wgsl`; zero turns every part off.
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
    clouds: CloudShadowLookup,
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

/// A shadow map of the clouds, or the placeholder bound while a view has none.
pub(super) fn create_cloud_shadow_map(
    device: &wgpu::Device,
    label: &str,
    edge: u32,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: edge,
                height: edge,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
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
    /// Allocated while the cloud shadow feature runs in the view.
    pub(super) cloud_shadows: Option<wgpu::TextureView>,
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
            cloud_shadows: None,
        }
    }

    /// Turn every part off until this frame's features fill them, and allocate or
    /// free their textures; `true` when a texture changed.
    pub(super) fn begin_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        used: SkyInputs,
    ) -> bool {
        let allocated = SkyInputs {
            atmosphere: self.volume.is_some(),
            cloud_shadows: self.cloud_shadows.is_some(),
        };
        if used == SkyInputs::default() && allocated == used {
            return false;
        }
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&SkyUniform::default()));
        if used == allocated {
            return false;
        }
        if used.atmosphere != allocated.atmosphere {
            self.volume = used
                .atmosphere
                .then(|| create_volume(device, "engine sky volume", SKY_VOLUME_SIZE));
        }
        if used.cloud_shadows != allocated.cloud_shadows {
            self.cloud_shadows = used.cloud_shadows.then(|| {
                create_cloud_shadow_map(device, "engine cloud shadows", CLOUD_SHADOW_EDGE)
            });
        }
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

    /// The clouds' shadow map is filled: shadow the sun with it as `lookup` says.
    pub(super) fn enable_cloud_shadows(&self, queue: &wgpu::Queue, lookup: &CloudShadowLookup) {
        let offset = std::mem::offset_of!(SkyUniform, clouds) as u64;
        queue.write_buffer(&self.uniform, offset, bytemuck::bytes_of(lookup));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{ShaderComposer, validate_wgsl};

    #[test]
    fn the_shader_uniform_has_the_rust_layout() {
        let source = ShaderComposer::new()
            .compose("#import engine::lighting")
            .unwrap();
        let module = validate_wgsl(&source).unwrap();
        let (members, span) = module
            .types
            .iter()
            .find_map(|(_, ty)| match &ty.inner {
                naga::TypeInner::Struct { members, span }
                    if ty.name.as_deref() == Some("EngineSky") =>
                {
                    Some((members, *span))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(u64::from(span), SKY_UNIFORM_BYTES);
        let offset = |name: &str| {
            let member = members.iter().find(|m| m.name.as_deref() == Some(name));
            member.unwrap().offset as usize
        };
        let clouds = std::mem::offset_of!(SkyUniform, clouds);
        assert_eq!(offset("aerial"), std::mem::offset_of!(SkyUniform, aerial));
        assert_eq!(
            [
                offset("cloud_right"),
                offset("cloud_up"),
                offset("cloud_sun")
            ],
            [
                clouds + std::mem::offset_of!(CloudShadowLookup, right),
                clouds + std::mem::offset_of!(CloudShadowLookup, up),
                clouds + std::mem::offset_of!(CloudShadowLookup, sun),
            ]
        );
    }
}
