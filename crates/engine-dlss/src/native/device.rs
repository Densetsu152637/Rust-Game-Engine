//! Vulkan device creation with the extensions NGX requests.
use super::{
    Exclusive, SESSION_ACTIVE, Wide, check, engine_ngx_device_extensions, validate_options, wide,
};
use crate::{Error, Feature, Result, SessionOptions};
use ash::vk::{self, Handle};
use std::{
    ffi::{CStr, CString, c_char},
    sync::atomic::Ordering,
};

impl Feature {
    pub(super) fn native_id(self) -> Result<u32> {
        match self {
            Self::SuperResolution => Ok(1),
            Self::FrameGeneration => Ok(11),
            Self::RayReconstruction => Ok(13),
            Self::NeuralRendering => {
                Err(Error::Unavailable("no public neural-rendering ABI".into()))
            }
        }
    }
}

fn require_nvidia(vendor: u32) -> Result<()> {
    if vendor != 0x10de {
        return Err(Error::Unavailable(
            "DLSS requires an NVIDIA Vulkan adapter".into(),
        ));
    }
    Ok(())
}

#[test]
fn unsupported_hardware_reports_vendor_requirement() {
    let error = require_nvidia(0x1002).expect_err("unsupported Vulkan adapter");
    assert!(matches!(error, Error::Unavailable(msg) if msg.contains("NVIDIA")));
}

/// Create a Vulkan device with the SR extensions requested by the installed NGX
/// runtime. Unsupported adapters and unknown extension requirements are errors;
/// the caller can create its ordinary wgpu device and retain normal rendering.
///
/// # Errors
///
/// The errors of [`create_device_for_features`].
pub fn create_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
    options: &SessionOptions,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    create_device_for_features(adapter, desc, options, &[Feature::SuperResolution])
}
/// Query the union of device extensions for the requested native features. This
/// prepares a device; it does not claim any feature was initialized or evaluated.
///
/// # Errors
///
/// [`Error::InvalidInput`] for rejected options, features or limits,
/// [`Error::Unavailable`] without a capable NVIDIA Vulkan adapter, runtime or
/// reviewed extension, [`Error::Native`] when the NGX query fails and
/// [`Error::Gpu`] when Vulkan or wgpu cannot create the device.
pub fn create_device_for_features(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
    options: &SessionOptions,
    features: &[Feature],
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let maximum = adapter.limits().max_texture_dimension_2d;
    validate_options(options, maximum, features)?;
    require_nvidia(adapter.get_info().vendor)?;
    if !adapter.features().contains(desc.required_features)
        || !desc.required_limits.check_limits(&adapter.limits())
    {
        return Err(Error::InvalidInput(
            "requested device features or limits exceed adapter capabilities".into(),
        ));
    }
    let project = CString::new(options.project_id.as_str())
        .map_err(|_| Error::InvalidInput("project ID contains NUL".into()))?;
    let logs = wide(&options.log_dir)?;
    let plugins = wide(&options.runtime_dir)?;
    let _exclusive = SESSION_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| Exclusive)
        .map_err(|_| Error::Unavailable("cannot query NGX while a session is active".into()))?;
    // SAFETY: guard borrowed only; no raw adapter/instance is destroyed.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }
        .ok_or_else(|| Error::Unavailable("DLSS requires Vulkan".into()))?;
    let required = query_extensions(&hal, features, &project, &logs, &plugins)?;
    let extensions = reviewed_extensions(&hal, &required)?;
    if extensions.contains(&c"VK_KHR_buffer_device_address") {
        require_buffer_device_address(&hal)?;
    }
    // SAFETY: all additional extensions were queried from NGX and confirmed
    // supported; existing features/extensions are untouched. The returned HAL
    // device is imported into the very adapter that created it.
    unsafe {
        let hal_ref = &*hal;
        let raw = hal
            .open_with_callback(
                desc.required_features,
                &desc.required_limits,
                &desc.memory_hints,
                Some(Box::new(move |args| {
                    for extension in extensions {
                        if !args.extensions.contains(&extension) {
                            args.extensions.push(extension);
                        }
                    }
                    *args.device_features =
                        hal_ref.physical_device_features(args.extensions, desc.required_features);
                })),
            )
            .map_err(|e| Error::Gpu(format!("DLSS device creation: {e}")))?;
        adapter
            .create_device_from_hal::<wgpu::hal::api::Vulkan>(raw, desc)
            .map_err(|e| Error::Gpu(format!("DLSS device import: {e}")))
    }
}
/// Union of the device extensions NGX requests for `features`.
fn query_extensions(
    hal: &wgpu::hal::vulkan::Adapter,
    features: &[Feature],
    project: &CStr,
    logs: &[Wide],
    plugins: &[Wide],
) -> Result<Vec<CString>> {
    let instance = hal.shared_instance();
    let mut required = Vec::new();
    for feature in features {
        let feature_id = feature.native_id()?;
        let mut names = [[0 as c_char; 256]; 16];
        let mut count = 0;
        // SAFETY: valid borrowed Vulkan handles and output storage, with exact C ABI.
        check("device extension query", unsafe {
            engine_ngx_device_extensions(
                instance.raw_instance().handle().as_raw(),
                hal.raw_physical_device().as_raw(),
                feature_id,
                project.as_ptr(),
                logs.as_ptr(),
                plugins.as_ptr(),
                names.as_mut_ptr().cast(),
                16,
                &mut count,
            )
        })?;
        for name in &names[..count as usize] {
            // SAFETY: bridge bounds the count and terminates every entry.
            required.push(unsafe { CStr::from_ptr(name.as_ptr()) }.to_owned());
        }
    }
    Ok(required)
}
/// Confirm the adapter supports every requested extension and map each to the
/// reviewed static name.
fn reviewed_extensions(
    hal: &wgpu::hal::vulkan::Adapter,
    required: &[CString],
) -> Result<Vec<&'static CStr>> {
    let instance = hal.shared_instance();
    // SAFETY: physical device is borrowed from this instance.
    let supported = unsafe {
        instance
            .raw_instance()
            .enumerate_device_extension_properties(hal.raw_physical_device())
    }
    .map_err(|e| Error::Gpu(e.to_string()))?;
    let mut extensions = Vec::new();
    for name in required {
        let name = name.as_c_str();
        if !supported.iter().any(|p| {
            // SAFETY: Vulkan extension properties contain terminated names.
            unsafe { CStr::from_ptr(p.extension_name.as_ptr()) == name }
        }) {
            return Err(Error::Unavailable(format!(
                "GPU lacks required DLSS extension {}",
                name.to_string_lossy()
            )));
        }
        // wgpu-hal requires static extension names. Keep a bounded verified SDK
        // allowlist rather than leaking runtime strings into process memory.
        let extension = match name.to_bytes() {
            b"VK_NVX_binary_import" => c"VK_NVX_binary_import",
            b"VK_NVX_image_view_handle" => c"VK_NVX_image_view_handle",
            b"VK_KHR_push_descriptor" => c"VK_KHR_push_descriptor",
            b"VK_KHR_buffer_device_address" => c"VK_KHR_buffer_device_address",
            _ => {
                return Err(Error::Unavailable(format!(
                    "unreviewed DLSS extension requirement {}",
                    name.to_string_lossy()
                )));
            }
        };
        extensions.push(extension);
    }
    Ok(extensions)
}
/// Fail unless the physical device offers Vulkan buffer device addresses.
fn require_buffer_device_address(hal: &wgpu::hal::vulkan::Adapter) -> Result<()> {
    let instance = hal.shared_instance();
    let mut address = vk::PhysicalDeviceBufferDeviceAddressFeatures::default();
    let mut properties = vk::PhysicalDeviceFeatures2::default().push_next(&mut address);
    // SAFETY: supported Vulkan physical device; this only queries features.
    unsafe {
        instance
            .raw_instance()
            .get_physical_device_features2(hal.raw_physical_device(), &mut properties);
    }
    if address.buffer_device_address == 0 {
        return Err(Error::Unavailable(
            "DLSS requires Vulkan buffer device addresses".into(),
        ));
    }
    Ok(())
}
