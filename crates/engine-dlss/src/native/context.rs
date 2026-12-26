//! The shared NGX runtime that SR, RR and frame-generation features retain.
use super::{
    Exclusive, SESSION_ACTIVE, Wide, check, engine_ngx_close_context, engine_ngx_open,
    validate_options, wide,
};
use crate::{Error, Feature, Result, SessionOptions};
use ash::vk::Handle;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::NonNull,
    rc::Rc,
    sync::atomic::Ordering,
};

struct RuntimeBridge(NonNull<c_void>);
impl Drop for RuntimeBridge {
    fn drop(&mut self) {
        // SAFETY: the last Context reference is gone; feature owners retain a
        // Context, so all per-feature handles are already released.
        unsafe {
            engine_ngx_close_context(self.0.as_ptr());
        }
    }
}
struct Runtime {
    feature: Feature,
    bridge: RuntimeBridge,
    device: wgpu::Device,
    queue: wgpu::Queue,
    device_name: String,
    driver_version: u32,
    _exclusive: Exclusive,
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
    }
}
/// One thread-confined NGX runtime shared by SR, RR and frame-generation features.
/// Cloning this context retains the device/runtime; each feature owns independent
/// parameter maps and feature handles. Calls are serialized on its owner thread.
#[derive(Clone)]
#[must_use]
pub struct Context {
    inner: Rc<Runtime>,
}
impl Context {
    /// Device/queue identity is checked before NGX is invoked. wgpu's native
    /// device and instance ownership are retained by the cloned device handle.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`] without a supported NVIDIA Vulkan device, driver and
    /// runtime, or while another NGX session owns the process; [`Error::InvalidInput`]
    /// for rejected options or a queue of another device; [`Error::Native`] when NGX
    /// fails to initialize.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: &SessionOptions,
    ) -> Result<Self> {
        Self::open(device, queue, options, crate::Feature::SuperResolution)
    }

    /// Open NGX for frame generation without requiring Super Resolution.
    ///
    /// # Errors
    ///
    /// As for [`Self::new`], checking FG runtime, extensions and capabilities.
    pub fn for_frame_generation(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: &SessionOptions,
    ) -> Result<Self> {
        Self::open(device, queue, options, crate::Feature::FrameGeneration)
    }

    pub(super) fn feature(&self) -> Feature {
        self.inner.feature
    }

    pub(super) fn open(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: &SessionOptions,
        feature: crate::Feature,
    ) -> Result<Self> {
        validate_options(
            options,
            device.limits().max_texture_dimension_2d,
            &[feature],
        )?;
        let project = CString::new(options.project_id.as_str())
            .map_err(|_| Error::InvalidInput("project ID contains NUL".into()))?;
        let logs = wide(&options.log_dir)?;
        let plugins = wide(&options.runtime_dir)?;
        let _exclusive = SESSION_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Exclusive)
            .map_err(|_| {
                Error::Unavailable("only one NGX session may own the process runtime".into())
            })?;
        // SAFETY: the cloned device keeps the Vulkan device and instance alive,
        // and SESSION_ACTIVE excludes a second NGX runtime from this crate. This
        // guard only borrows the backend; no handle is retained by Rust. A
        // different NGX integration in the process (e.g. Streamline) is not
        // detectable here and is unsupported (docs/dlss.md).
        let hal = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
            .ok_or_else(|| Error::Unavailable("DLSS adapter requires the Vulkan backend".into()))?;
        // SAFETY: borrowed HAL handles only; neither is destroyed or retained.
        let queue_hal = unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
            .ok_or_else(|| Error::InvalidInput("DLSS queue is not Vulkan".into()))?;
        if queue_hal.raw_device().handle() != hal.raw_device().handle() {
            return Err(Error::InvalidInput(
                "DLSS queue and device do not match".into(),
            ));
        }
        drop(queue_hal);
        let instance = hal.shared_instance();
        // SAFETY: the physical device is owned by this live Vulkan instance.
        let properties = unsafe {
            instance
                .raw_instance()
                .get_physical_device_properties(hal.raw_physical_device())
        };
        if properties.vendor_id != 0x10de {
            return Err(Error::Unavailable(
                "DLSS requires a supported NVIDIA GPU".into(),
            ));
        }
        let bridge = open_runtime(&hal, &project, &logs, &plugins, feature)?;

        // SAFETY: Vulkan specifies a terminated device-name array.
        let device_name = unsafe { CStr::from_ptr(properties.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            inner: Rc::new(Runtime {
                feature,
                bridge,
                device: device.clone(),
                queue: queue.clone(),
                device_name,
                driver_version: properties.driver_version,
                _exclusive,
            }),
        })
    }
    /// The device the runtime was created on.
    pub fn device(&self) -> &wgpu::Device {
        &self.inner.device
    }
    /// The queue evaluations are submitted to.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.inner.queue
    }
    pub(crate) fn native_handle(&self) -> *mut c_void {
        self.inner.bridge.0.as_ptr()
    }
    /// Vulkan physical device name.
    pub fn device_name(&self) -> &str {
        &self.inner.device_name
    }
    /// Vulkan driver version of the device.
    pub fn driver_version(&self) -> u32 {
        self.inner.driver_version
    }
}
/// Open the process NGX runtime on the borrowed Vulkan device.
fn open_runtime(
    hal: &wgpu::hal::vulkan::Device,
    project: &CStr,
    logs: &[Wide],
    plugins: &[Wide],
    feature: Feature,
) -> Result<RuntimeBridge> {
    let instance = hal.shared_instance();
    let instance_ext: Vec<_> = instance.extensions().iter().map(|s| s.as_ptr()).collect();
    let device_ext: Vec<_> = hal
        .enabled_device_extensions()
        .iter()
        .map(|s| s.as_ptr())
        .collect();
    let mut raw = std::ptr::null_mut();
    let mut missing = [0 as c_char; 256];
    // SAFETY: all input strings/arrays and output storage live through this
    // synchronous call; signatures/layout are defined in native/ngx.cpp.
    let result = unsafe {
        engine_ngx_open(
            feature.native_id()?,
            instance.raw_instance().handle().as_raw(),
            hal.raw_physical_device().as_raw(),
            hal.raw_device().handle().as_raw(),
            instance.entry().static_fn().get_instance_proc_addr,
            instance.raw_instance().fp_v1_0().get_device_proc_addr,
            project.as_ptr(),
            logs.as_ptr(),
            plugins.as_ptr(),
            instance_ext.as_ptr(),
            instance_ext.len() as u32,
            device_ext.as_ptr(),
            device_ext.len() as u32,
            &mut raw,
            missing.as_mut_ptr(),
            missing.len() as u32,
        )
    };
    if missing[0] != 0 {
        // SAFETY: bridge always writes a terminated string into this buffer.
        let missing = unsafe { CStr::from_ptr(missing.as_ptr()) }.to_string_lossy();
        return Err(Error::Unavailable(format!(
            "Vulkan device lacks required DLSS extension {missing}; recreate it with this extension"
        )));
    }
    if feature != Feature::SuperResolution && result != 0 {
        return Err(Error::Unavailable(format!(
            "DLSS {} initialization/capability failed (NGX 0x{result:08x})",
            if feature == Feature::FrameGeneration {
                "Frame Generation"
            } else {
                "Ray Reconstruction"
            }
        )));
    }
    check("initialization/capability", result)?;
    Ok(RuntimeBridge(NonNull::new(raw).ok_or_else(|| {
        Error::Unavailable("NGX returned a null session".into())
    })?))
}
