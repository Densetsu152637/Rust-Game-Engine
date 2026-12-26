//! Generator creation: runtime, extension and capability checks.
use super::target::{create_flag_buffers, create_targets};
use super::{
    Bridge, Caps, FG_RUNTIME, FrameGenerator, Wide, check, engine_ngx_api_version,
    engine_ngx_create_fg, engine_ngx_create_fg_feature, engine_ngx_fg_missing_extension,
    engine_ngx_fg_multi_frame_max,
};
use crate::{
    ColorFormat, Context, Error, FrameGenerationOptions, FrameGenerationStatus, Result,
    SessionOptions,
};
use ash::vk::{self, Handle};
use std::{
    ffi::{CString, c_char},
    ptr::NonNull,
};

impl FrameGenerator {
    /// Initialize an FG-only runtime from session options (which name
    /// the runtime/log directories) and create a frame generator on it.
    ///
    /// # Errors
    ///
    /// The errors of [`Context::for_frame_generation`] and [`FrameGenerator::with_context`].
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        session: &SessionOptions,
        options: FrameGenerationOptions,
    ) -> Result<Self> {
        let context = Context::for_frame_generation(device, queue, session)?;
        Self::with_context(context, session, options)
    }
    /// Check FG's Vulkan extension requirements against the context device,
    /// query the driver's FG capability, allocate private resources and create
    /// the NGX feature (so `multi_frame_max` is final before the first pair).
    /// `session` must carry the project ID and directories used for `context`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] for rejected options, directories or runtime file,
    /// [`Error::Unavailable`] without the runtime, extensions or driver support,
    /// [`Error::Native`] when an NGX query or feature creation fails and
    /// [`Error::Gpu`] when resources cannot be created.
    pub fn with_context(
        context: Context,
        session: &SessionOptions,
        options: FrameGenerationOptions,
    ) -> Result<Self> {
        let device = context.device().clone();
        let queue = context.queue().clone();
        options.validate(device.limits().max_texture_dimension_2d)?;
        validate_runtime(&session.runtime_dir)?;
        check_extensions(&context, session)?;
        let (color, native_color) = match options.color_format {
            ColorFormat::Rgba8Unorm => {
                (wgpu::TextureFormat::Rgba8Unorm, vk::Format::R8G8B8A8_UNORM)
            }
            ColorFormat::Rgba16Float => (
                wgpu::TextureFormat::Rgba16Float,
                vk::Format::R16G16B16A16_SFLOAT,
            ),
        };
        let (bridge, caps) = create_bridge(&context, &options, native_color)?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let targets = create_targets(&device, &options, color, native_color);
        let (disable, readback) = create_flag_buffers(&device);
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(Error::Gpu(format!("DLSS-G resource creation: {error}")));
        }
        let status = FrameGenerationStatus {
            device_name: context.device_name().into(),
            driver_version: context.driver_version(),
            minimum_driver: [caps.min_driver_major, caps.min_driver_minor],
            multi_frame_max: caps.multi_frame_max.max(1),
            // SAFETY: no pointers or runtime state; returns a header constant.
            sdk_api_version: unsafe { engine_ngx_api_version() },
            output_size: options.output_size,
            render_size: options.render_size,
            color_format: options.color_format,
            evaluated_frames: 0,
        };
        let mut generator = Self {
            bridge,
            device,
            queue,
            targets,
            disable,
            readback,
            pending: None,
            options,
            status,
            failure: None,
            history: false,
            pair_reset: true,
            pair_disabled: None,
            frame_id: 0,
            last: None,
            context,
        };
        generator.create_feature()?;
        Ok(generator)
    }
    /// Record NGX feature creation in its own submission and wait for it, then
    /// read the feature's MultiFrameCountMax before any pair can start.
    fn create_feature(&mut self) -> Result<()> {
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("DLSS-G feature creation"),
            });
        // SAFETY: no pass is open; native code only records into this command
        // buffer, which is submitted and completed before it is reused.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|hal| {
                let hal =
                    hal.ok_or_else(|| Error::Gpu("Vulkan command encoder unavailable".into()))?;
                check(
                    "frame generation feature creation",
                    engine_ngx_create_fg_feature(self.bridge.0.as_ptr(), hal.raw_handle().as_raw()),
                )
            })
        }?;
        let index = self.queue.submit([encoder.finish()]);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| Error::Gpu(format!("DLSS-G feature creation completion: {e}")))?;
        // SAFETY: live, uniquely owned bridge; reads its own parameter map.
        self.status.multi_frame_max =
            unsafe { engine_ngx_fg_multi_frame_max(self.bridge.0.as_ptr()) };
        Ok(())
    }
}

/// Query the driver's FG capability and create the native generator, or name
/// why frame generation is unavailable.
fn create_bridge(
    context: &Context,
    options: &FrameGenerationOptions,
    native_color: vk::Format,
) -> Result<(Bridge, Caps)> {
    let mut raw = std::ptr::null_mut();
    let mut caps = Caps::default();
    // SAFETY: the shared context is initialized, thread confined and
    // retained by this generator; output storage lives through the call.
    let code = unsafe {
        engine_ngx_create_fg(
            context.native_handle(),
            options.output_size[0],
            options.output_size[1],
            options.render_size[0],
            options.render_size[1],
            native_color.as_raw() as u32,
            u32::from(options.hudless),
            u32::from(options.ui_alpha),
            u32::from(options.output_real),
            u32::from(options.dynamic_resolution),
            &mut raw,
            &mut caps,
        )
    };
    if caps.runtime_missing != 0 {
        return Err(Error::Unavailable(format!(
            "NGX could not find the DLSS Frame Generation runtime ({FG_RUNTIME}) in the context's \
             runtime directory (FrameGeneration.FeatureInitResult=0x{:08x}); install NVIDIA's \
             official DLSS Frame Generation runtime",
            caps.init_result as u32
        )));
    }
    if code != 0 {
        return Err(Error::Unavailable(format!(
            "DLSS Frame Generation unavailable on {} (Vulkan driver 0x{:08x}): NGX result 0x{code:08x}, \
             FrameGeneration.Available={}, NeedsUpdatedDriver={}, minimum driver {}.{}, FeatureInitResult=0x{:08x}",
            context.device_name(),
            context.driver_version(),
            caps.available,
            caps.needs_updated_driver,
            caps.min_driver_major,
            caps.min_driver_minor,
            caps.init_result as u32,
        )));
    }
    let bridge = Bridge(
        NonNull::new(raw)
            .ok_or_else(|| Error::Unavailable("NGX returned a null FG bridge".into()))?,
    );
    Ok((bridge, caps))
}
pub(crate) fn validate_runtime(directory: &std::path::Path) -> Result<()> {
    let path = directory.join(FG_RUNTIME);
    #[cfg(windows)]
    let expected = b"MZ";
    #[cfg(not(windows))]
    let expected = b"\x7fELF";
    let mut magic = [0u8; 4];
    use std::io::Read;
    std::fs::File::open(&path)
        .and_then(|mut file| file.read_exact(&mut magic[..expected.len()]))
        .map_err(|e| {
            Error::Unavailable(format!(
                "official DLSS Frame Generation runtime missing or unreadable: {} ({e})",
                path.display()
            ))
        })?;
    if &magic[..expected.len()] != expected {
        return Err(Error::InvalidInput(format!(
            "{} is not a native library for this platform",
            path.display()
        )));
    }
    Ok(())
}
/// Fail with the missing extension's name when the context device lacks a
/// Vulkan instance/device extension NGX requires for frame generation.
fn check_extensions(context: &Context, session: &SessionOptions) -> Result<()> {
    let project = CString::new(session.project_id.as_str())
        .map_err(|_| Error::InvalidInput("project ID contains NUL".into()))?;
    let logs = wide(&session.log_dir)?;
    let plugins = wide(&session.runtime_dir)?;
    // SAFETY: borrowed HAL guard of the context's live device; no handle is
    // destroyed or retained after the synchronous query below.
    let hal = unsafe { context.device().as_hal::<wgpu::hal::api::Vulkan>() }
        .ok_or_else(|| Error::Unavailable("DLSS-G requires the Vulkan backend".into()))?;
    let instance = hal.shared_instance();
    let instance_ext: Vec<_> = instance.extensions().iter().map(|s| s.as_ptr()).collect();
    let device_ext: Vec<_> = hal
        .enabled_device_extensions()
        .iter()
        .map(|s| s.as_ptr())
        .collect();
    let mut missing = [0 as c_char; 256];
    // SAFETY: all strings/arrays and the output buffer outlive this synchronous
    // call; signature and layout are defined in native/ngx_dlssg.cpp.
    let code = unsafe {
        engine_ngx_fg_missing_extension(
            instance.raw_instance().handle().as_raw(),
            hal.raw_physical_device().as_raw(),
            project.as_ptr(),
            logs.as_ptr(),
            plugins.as_ptr(),
            instance_ext.as_ptr(),
            instance_ext.len() as u32,
            device_ext.as_ptr(),
            device_ext.len() as u32,
            missing.as_mut_ptr(),
            missing.len() as u32,
        )
    };
    if missing[0] != 0 {
        // SAFETY: the bridge always terminates the string it writes here.
        let name = unsafe { std::ffi::CStr::from_ptr(missing.as_ptr()) }.to_string_lossy();
        return Err(Error::Unavailable(format!(
            "Vulkan device lacks DLSS Frame Generation extension {name}; create it with \
             create_device_for_features(.., &[Feature::FrameGeneration, ..])"
        )));
    }
    check("frame generation extension query", code)
}
fn wide(path: &std::path::Path) -> Result<Vec<Wide>> {
    #[cfg(windows)]
    let mut value: Vec<Wide> = {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().collect()
    };
    #[cfg(not(windows))]
    let mut value: Vec<Wide> = path
        .to_str()
        .ok_or_else(|| Error::InvalidInput("DLSS path is not valid UTF-8".into()))?
        .chars()
        .map(|c| c as u32)
        .collect();
    if value.contains(&0) {
        return Err(Error::InvalidInput("DLSS path contains NUL".into()));
    }
    value.push(0);
    Ok(value)
}
