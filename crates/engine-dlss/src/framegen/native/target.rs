//! Private textures and buffers of the frame generator.
use super::{DISABLE_SIZE, Image, extent};
use crate::{Error, FrameGenerationOptions, Result};
use ash::vk::{self, Handle};

pub(super) struct Target {
    pub(super) texture: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    format: vk::Format,
}
impl Target {
    fn new(
        device: &wgpu::Device,
        label: &str,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        native: vk::Format,
        output: bool,
    ) -> Self {
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::RENDER_ATTACHMENT;
        if output {
            usage |= wgpu::TextureUsages::STORAGE_BINDING;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self {
            texture,
            view,
            format: native,
        }
    }
    pub(super) fn native(&self) -> Result<Image> {
        // Private texture on the generator's live device. Handles are
        // extracted one guard at a time because wgpu's snatch lock is not
        // recursive; the generator owns the resources through GPU completion.
        let image = {
            // SAFETY: the guard only borrows the texture within this block.
            let hal = unsafe { self.texture.as_hal::<wgpu::hal::api::Vulkan>() }
                .ok_or_else(|| Error::Gpu("frame generation texture unavailable".into()))?;
            // SAFETY: copies the handle value; ownership stays with wgpu.
            unsafe { hal.raw_handle().as_raw() }
        };
        let view = {
            // SAFETY: same ownership and lifetime as the image above.
            let hal = unsafe { self.view.as_hal::<wgpu::hal::api::Vulkan>() }
                .ok_or_else(|| Error::Gpu("frame generation view unavailable".into()))?;
            // SAFETY: copies the handle value; ownership stays with wgpu.
            unsafe { hal.raw_handle().as_raw() }
        };
        Ok(Image {
            image,
            view,
            width: self.texture.width(),
            height: self.texture.height(),
            format: self.format.as_raw() as u32,
        })
    }
}
/// The private backbuffer, depth, motion, HUD-less and generated targets, in
/// the order of the `BACKBUFFER`..`OUTPUT` indices.
pub(super) fn create_targets(
    device: &wgpu::Device,
    options: &FrameGenerationOptions,
    color: wgpu::TextureFormat,
    native_color: vk::Format,
) -> [Target; 7] {
    let (output, render) = (options.output_size, options.render_size);
    [
        Target::new(
            device,
            "DLSS-G backbuffer",
            output,
            color,
            native_color,
            false,
        ),
        Target::new(
            device,
            "DLSS-G depth",
            render,
            wgpu::TextureFormat::R32Float,
            vk::Format::R32_SFLOAT,
            false,
        ),
        Target::new(
            device,
            "DLSS-G motion",
            render,
            wgpu::TextureFormat::Rg16Float,
            vk::Format::R16G16_SFLOAT,
            false,
        ),
        Target::new(
            device,
            "DLSS-G HUD-less",
            if options.hudless { output } else { [1, 1] },
            color,
            native_color,
            false,
        ),
        Target::new(
            device,
            "DLSS-G generated",
            output,
            color,
            native_color,
            true,
        ),
        Target::new(
            device,
            "DLSS-G UI alpha",
            if options.ui_alpha { output } else { [1, 1] },
            wgpu::TextureFormat::R8Unorm,
            vk::Format::R8_UNORM,
            false,
        ),
        Target::new(
            device,
            "DLSS-G real",
            if options.output_real { output } else { [1, 1] },
            color,
            native_color,
            true,
        ),
    ]
}
/// The NGX disable-interpolation flag buffer and its readback copy.
pub(super) fn create_flag_buffers(device: &wgpu::Device) -> (wgpu::Buffer, wgpu::Buffer) {
    let disable = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("DLSS-G disable interpolation"),
        size: DISABLE_SIZE,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("DLSS-G disable readback"),
        size: DISABLE_SIZE * super::evaluate::MAX_BATCH as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    (disable, readback)
}
