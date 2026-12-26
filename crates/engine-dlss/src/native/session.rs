//! Shared SR and RR upscaler recording and private texture ownership.
use super::{
    CameraMatrices, Image, NativeFrame, check, engine_ngx_api_version, engine_ngx_close,
    engine_ngx_create_upscaler, engine_ngx_evaluate, engine_ngx_settings,
};
use crate::{
    Context, Error, Feature, Frame, Quality, ReconstructionFrame, Result, SessionOptions, Status,
};
use ash::vk::{self, Handle};
use std::{ffi::c_void, ptr::NonNull};

struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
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
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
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
}
struct Bridge(NonNull<c_void>);
impl Drop for Bridge {
    fn drop(&mut self) {
        // SAFETY: sole owner, synchronous evaluation and Session::drop wait for
        // submitted work; native close releases its objects in dependency order.
        unsafe {
            engine_ngx_close(self.0.as_ptr());
        }
    }
}
/// A single, thread-confined NGX SR session with owned input/output textures.
/// Every evaluation submits and waits; this conservative synchronization is
/// intentional until the renderer has an asynchronous lifetime integration.
/// Resize/quality changes require replacing the session and resetting history.
#[must_use]
pub struct Session {
    bridge: Bridge,
    device: wgpu::Device,
    queue: wgpu::Queue,
    targets: Vec<Target>,
    staging: Vec<Target>,
    quality: Quality,
    status: Status,
    failure: Option<Error>,
    context: Context,
}
impl Session {
    /// Initialize an SR session after checking platform, GPU, plugin, extensions
    /// and the NGX driver's actual capability response.
    ///
    /// Device/queue identity and resource ownership are enforced internally.
    /// Exposed views refer to staging textures; native pointers never refer to
    /// resources a caller can destroy.
    ///
    /// # Errors
    ///
    /// The errors of [`Context::new`] and [`Session::with_context`].
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: SessionOptions,
    ) -> Result<Self> {
        let context = Context::new(device, queue, &options)?;
        Self::with_context(context, options.output_size, options.quality)
    }
    /// Create an SR feature on an existing shared runtime.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] for zero or oversized dimensions,
    /// [`Error::Native`] when NGX rejects the feature or settings query,
    /// [`Error::Unavailable`] without a native feature handle and [`Error::Gpu`] when
    /// the textures cannot be created.
    pub fn with_context(context: Context, output_size: [u32; 2], quality: Quality) -> Result<Self> {
        if context.feature() != Feature::SuperResolution {
            return Err(Error::Unavailable(
                "Super Resolution requires an SR-capable context".into(),
            ));
        }
        Self::open(context, output_size, quality)
    }

    pub(crate) fn reconstruction(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: SessionOptions,
    ) -> Result<Self> {
        let context = Context::open(device, queue, &options, Feature::RayReconstruction)?;
        Self::open(context, options.output_size, options.quality)
    }

    fn open(context: Context, output_size: [u32; 2], quality: Quality) -> Result<Self> {
        let device = context.device();
        let queue = context.queue();
        if output_size
            .into_iter()
            .any(|x| x == 0 || x > device.limits().max_texture_dimension_2d)
        {
            return Err(Error::InvalidInput("invalid DLSS output dimensions".into()));
        }
        let mut raw = std::ptr::null_mut();
        // SAFETY: shared context is initialized, thread confined and retained by
        // this feature; the returned feature is uniquely owned by Bridge.
        check("create upscaler parameter map", unsafe {
            engine_ngx_create_upscaler(context.native_handle(), &mut raw)
        })?;
        let handle =
            NonNull::new(raw).ok_or_else(|| Error::Unavailable("null NGX handle".into()))?;
        let bridge = Bridge(handle);
        let (mut width, mut height, mut major, mut minor) = (0, 0, 0, 0);
        // SAFETY: live session and uniquely borrowed output integers.
        check("optimal settings", unsafe {
            engine_ngx_settings(
                bridge.0.as_ptr(),
                output_size[0],
                output_size[1],
                quality.native(),
                &mut width,
                &mut height,
                &mut major,
                &mut minor,
            )
        })?;
        if width == 0
            || height == 0
            || width > device.limits().max_texture_dimension_2d
            || height > device.limits().max_texture_dimension_2d
        {
            return Err(Error::InvalidInput(
                "NGX returned invalid render dimensions".into(),
            ));
        }
        let render_size = [width, height];
        let status = Status {
            device_name: context.device_name().into(),
            driver_version: context.driver_version(),
            minimum_driver: [major, minor],
            // SAFETY: no pointers or mutable runtime state; returns header constant.
            sdk_api_version: unsafe { engine_ngx_api_version() },
            runtime_version: None,
            render_size,
            output_size,
            evaluated_frames: 0,
        };
        let (targets, staging) = create_targets(&context, render_size, output_size)?;
        Ok(Self {
            bridge,
            device: device.clone(),
            queue: queue.clone(),
            targets,
            staging,
            quality,
            status,
            failure: None,
            context,
        })
    }
    /// The shared runtime this session retains.
    pub fn context(&self) -> &Context {
        &self.context
    }
    /// Device, driver, size and evaluation facts.
    pub fn status(&self) -> &Status {
        &self.status
    }
    /// Color HDR, linear clip depth in `[0,1]`, and current-to-previous pixel motion.
    /// Submit all producers to the session's queue before calling evaluate.
    /// Returns the color, depth and motion views in that order.
    pub fn inputs(&self) -> [&wgpu::TextureView; 3] {
        [
            &self.staging[0].view,
            &self.staging[1].view,
            &self.staging[2].view,
        ]
    }
    pub(crate) fn last_rr_reset(&self) -> Option<bool> {
        if self.status.evaluated_frames == 0 || self.failure.is_some() {
            return None;
        }
        // SAFETY: this session owns the live bridge and serializes all evaluations.
        Some(unsafe { super::engine_ngx_last_rr_reset(self.bridge.0.as_ptr()) != 0 })
    }

    pub(crate) fn reconstruction_inputs(&self) -> [&wgpu::TextureView; 6] {
        [0, 1, 2, 4, 5, 6].map(|i| &self.staging[i].view)
    }

    /// View of the upscaled output staging texture.
    pub fn output(&self) -> &wgpu::TextureView {
        &self.staging[3].view
    }
    /// Readback/resolve source. Destroying it causes later evaluation to fail;
    /// native resources remain private and cannot be freed through this handle.
    pub fn output_texture(&self) -> &wgpu::Texture {
        &self.staging[3].texture
    }
    /// Upscale the current inputs into the output, then wait for the GPU.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] for invalid constants or destroyed staging textures,
    /// [`Error::Native`] or [`Error::Gpu`] for an evaluation failure, which poisons
    /// the session: later calls return the same error.
    pub fn evaluate(&mut self, frame: Frame) -> Result<()> {
        frame.validate()?;
        self.submit(frame, None)
    }

    pub(crate) fn evaluate_reconstruction(&mut self, frame: ReconstructionFrame) -> Result<()> {
        let camera = CameraMatrices {
            world_to_view: frame.world_to_view,
            view_to_clip: frame.view_to_clip,
        };
        self.submit(frame.frame, Some(&camera))
    }

    fn submit(&mut self, frame: Frame, camera: Option<&CameraMatrices>) -> Result<()> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        for target in &self.staging {
            // SAFETY: only testing liveness. No raw handle escapes the guard;
            // concurrent destruction cannot affect the private native targets.
            if unsafe { target.texture.as_hal::<wgpu::hal::api::Vulkan>() }.is_none() {
                return Err(Error::InvalidInput(
                    "DLSS staging texture was destroyed".into(),
                ));
            }
        }
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.evaluate_inner(frame, camera);
        let validation = pollster::block_on(scope.pop());
        let result = match validation {
            Some(error) => Err(Error::Gpu(format!("DLSS GPU validation: {error}"))),
            None => result,
        };
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        if result.is_ok() {
            self.status.evaluated_frames += 1;
        }
        result
    }
    fn evaluate_inner(&mut self, frame: Frame, camera: Option<&CameraMatrices>) -> Result<()> {
        let transitions = self.tracked_transitions();
        // wgpu 30 forbids mixing its commands and raw commands in one encoder.
        // Submit the tracked transitions immediately before the native buffer.
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("NGX native commands"),
            });
        let images = self.native_images()?;
        let native_frame = NativeFrame {
            jitter_x: frame.jitter[0],
            jitter_y: frame.jitter[1],
            motion_x: frame.motion_scale[0],
            motion_y: frame.motion_scale[1],
            delta_ms: frame.delta_ms,
            reset: u32::from(frame.reset || self.status.evaluated_frames == 0),
        };
        // SAFETY: no render pass is open; native code records into this command
        // buffer only, never ends it, and preserves resource states as required
        // by NGX. Owned textures stay alive through submission and completion.
        let result = unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|hal| {
                let hal =
                    hal.ok_or_else(|| Error::Gpu("Vulkan command encoder unavailable".into()))?;
                check(
                    "evaluation",
                    engine_ngx_evaluate(
                        self.bridge.0.as_ptr(),
                        hal.raw_handle().as_raw(),
                        self.quality.native(),
                        images.as_ptr(),
                        &native_frame,
                        camera.map_or(std::ptr::null(), std::ptr::from_ref),
                    ),
                )
            })
        };

        if let Err(error) = result {
            self.failure = Some(error.clone());
            return Err(error);
        }
        let native = encoder.finish();
        let mut resolve = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS staging resolve"),
            });
        resolve.copy_texture_to_texture(
            self.targets[3].texture.as_image_copy(),
            self.staging[3].texture.as_image_copy(),
            self.targets[3].texture.size(),
        );
        let index = self.queue.submit([transitions, native, resolve.finish()]);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| Error::Gpu(format!("DLSS GPU completion: {e}")))?;
        Ok(())
    }
    /// Copy the staging inputs into the private targets and leave every target
    /// in the state the native evaluation expects.
    fn tracked_transitions(&self) -> wgpu::CommandBuffer {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("NGX upscaler evaluation"),
            });
        for (index, (source, destination)) in self.staging.iter().zip(&self.targets).enumerate() {
            if index == 3 {
                continue;
            }
            encoder.copy_texture_to_texture(
                source.texture.as_image_copy(),
                destination.texture.as_image_copy(),
                destination.texture.size(),
            );
        }
        // Make initialization visible to wgpu's tracker before native writes;
        // otherwise a subsequent read could lazily zero the native result.
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("initialize DLSS destination"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets[3].view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        encoder.transition_resources(
            std::iter::empty(),
            self.targets
                .iter()
                .enumerate()
                .map(|(i, t)| wgpu::TextureTransition {
                    texture: &t.texture,
                    selector: None,
                    state: if i == 3 {
                        wgpu::TextureUses::STORAGE_READ_WRITE
                    } else {
                        wgpu::TextureUses::RESOURCE
                    },
                }),
        );
        encoder.finish()
    }
    /// Raw handles of the private targets, in bridge order.
    fn native_images(&self) -> Result<[Image; 7]> {
        let mut images = std::array::from_fn(|_| Image::default());
        for (image_slot, target) in images.iter_mut().zip(&self.targets) {
            // Private owned textures on our live device. Extract handles
            // sequentially: wgpu's snatch lock cannot be recursively acquired.
            // The session retains all resource owners through GPU completion.
            let image = {
                // SAFETY: the guard only borrows the texture within this block.
                let hal = unsafe { target.texture.as_hal::<wgpu::hal::api::Vulkan>() }
                    .ok_or_else(|| Error::Gpu("DLSS texture was destroyed".into()))?;
                // SAFETY: copies the handle value; ownership stays with wgpu.
                unsafe { hal.raw_handle().as_raw() }
            };
            let view = {
                // SAFETY: same ownership and lifetime as the image above.
                let hal = unsafe { target.view.as_hal::<wgpu::hal::api::Vulkan>() }
                    .ok_or_else(|| Error::Gpu("DLSS view unavailable".into()))?;
                // SAFETY: copies the handle value; ownership stays with wgpu.
                unsafe { hal.raw_handle().as_raw() }
            };
            *image_slot = Image {
                image,
                view,
                width: target.texture.width(),
                height: target.texture.height(),
                format: target.format.as_raw() as u32,
            };
        }
        Ok(images)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // NGX feature objects cannot be released while GPU work uses them.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
    }
}
/// Both sets use the bridge order. The output stays at slot 3 even for RR.
fn create_targets(
    context: &Context,
    render_size: [u32; 2],
    output_size: [u32; 2],
) -> Result<(Vec<Target>, Vec<Target>)> {
    let device = context.device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let make_set = || {
        let hdr = |label, size, output| {
            Target::new(
                device,
                label,
                size,
                wgpu::TextureFormat::Rgba16Float,
                vk::Format::R16G16B16A16_SFLOAT,
                output,
            )
        };
        let mut targets = vec![
            hdr("DLSS scene HDR", render_size, false),
            Target::new(
                device,
                "DLSS clip depth",
                render_size,
                wgpu::TextureFormat::R32Float,
                vk::Format::R32_SFLOAT,
                false,
            ),
            Target::new(
                device,
                "DLSS motion",
                render_size,
                wgpu::TextureFormat::Rg16Float,
                vk::Format::R16G16_SFLOAT,
                false,
            ),
            hdr("DLSS output HDR", output_size, true),
        ];
        if context.feature() == Feature::RayReconstruction {
            targets.extend([
                hdr("RR diffuse", render_size, false),
                hdr("RR specular", render_size, false),
                hdr("RR normal and roughness", render_size, false),
            ]);
        }
        targets
    };
    let sets = (make_set(), make_set());
    if let Some(error) = pollster::block_on(scope.pop()) {
        return Err(Error::Gpu(format!("DLSS resource creation: {error}")));
    }
    Ok(sets)
}
