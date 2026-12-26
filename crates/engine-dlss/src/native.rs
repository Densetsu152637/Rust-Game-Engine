//! The only Rust unsafe boundary: borrowed wgpu-hal handles passed to a C ABI
//! compiled against NVIDIA's headers. Raw pointers never leave this module.
mod context;
mod device;
mod session;

pub use context::Context;
pub use device::{create_device, create_device_for_features};
pub use session::Session;

use crate::{Error, Feature, Result, SessionOptions};
use ash::vk;
use std::{
    ffi::{c_char, c_void},
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(windows)]
type Wide = u16;
#[cfg(not(windows))]
type Wide = u32;

#[repr(C)]
#[derive(Default)]
struct Image {
    image: u64,
    view: u64,
    width: u32,
    height: u32,
    format: u32,
}
#[repr(C)]
struct NativeFrame {
    jitter_x: f32,
    jitter_y: f32,
    motion_x: f32,
    motion_y: f32,
    delta_ms: f32,
    reset: u32,
}
#[repr(C)]
struct CameraMatrices {
    world_to_view: [f32; 16],
    view_to_clip: [f32; 16],
}
unsafe extern "C" {
    fn engine_ngx_api_version() -> u32;
    fn engine_ngx_create_upscaler(context: *mut c_void, out: *mut *mut c_void) -> u32;
    fn engine_ngx_close_context(context: *mut c_void);
    fn engine_ngx_device_extensions(
        instance: u64,
        physical: u64,
        feature: u32,
        project: *const c_char,
        logs: *const Wide,
        plugins: *const Wide,
        names: *mut c_char,
        capacity: u32,
        count: *mut u32,
    ) -> u32;
    fn engine_ngx_open(
        feature: u32,
        instance: u64,
        physical: u64,
        device: u64,
        gipa: vk::PFN_vkGetInstanceProcAddr,
        gdpa: vk::PFN_vkGetDeviceProcAddr,
        project: *const c_char,
        logs: *const Wide,
        plugins: *const Wide,
        instance_extensions: *const *const c_char,
        instance_count: u32,
        device_extensions: *const *const c_char,
        device_count: u32,
        out: *mut *mut c_void,
        missing: *mut c_char,
        missing_capacity: u32,
    ) -> u32;
    fn engine_ngx_settings(
        session: *mut c_void,
        width: u32,
        height: u32,
        quality: i32,
        render_width: *mut u32,
        render_height: *mut u32,
        driver_major: *mut u32,
        driver_minor: *mut u32,
    ) -> u32;
    fn engine_ngx_evaluate(
        session: *mut c_void,
        command: u64,
        quality: i32,
        images: *const Image,
        frame: *const NativeFrame,
        camera: *const CameraMatrices,
    ) -> u32;
    fn engine_ngx_last_rr_reset(session: *const c_void) -> u32;
    fn engine_ngx_close(session: *mut c_void);
}
static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
struct Exclusive;
impl Drop for Exclusive {
    fn drop(&mut self) {
        SESSION_ACTIVE.store(false, Ordering::Release);
    }
}

fn check(operation: &'static str, code: u32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Native { operation, code })
    }
}
fn validate_options(options: &SessionOptions, maximum: u32, features: &[Feature]) -> Result<()> {
    if !crate::is_project_id(&options.project_id)
        || options
            .output_size
            .into_iter()
            .any(|x| x == 0 || x > maximum)
    {
        return Err(Error::InvalidInput(
            "DLSS needs a GUID-shaped NGX project ID and valid nonzero output dimensions".into(),
        ));
    }
    for path in [&options.runtime_dir, &options.log_dir] {
        if !path.is_absolute() || !path.is_dir() {
            return Err(Error::InvalidInput(format!(
                "DLSS directory must be absolute and exist: {}",
                path.display()
            )));
        }
    }
    if features.is_empty() {
        return Err(Error::InvalidInput("no DLSS features requested".into()));
    }
    if features.contains(&Feature::FrameGeneration) {
        crate::framegen::native::setup::validate_runtime(&options.runtime_dir)?;
    }
    if features.contains(&Feature::RayReconstruction) {
        let name = if cfg!(windows) {
            "nvngx_dlssd.dll"
        } else {
            "libnvidia-ngx-dlssd.so.310.9.16"
        };
        validate_library(&options.runtime_dir.join(name))?;
    }
    if !features.contains(&Feature::SuperResolution) {
        return Ok(());
    }
    let name = if cfg!(windows) {
        "nvngx_dlss.dll"
    } else {
        "libnvidia-ngx-dlss.so.310.9.16"
    };
    validate_library(&options.runtime_dir.join(name))
}

fn validate_library(path: &std::path::Path) -> Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| {
        Error::Unavailable(format!(
            "official DLSS runtime missing: {} ({e})",
            path.display()
        ))
    })?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)
        .map_err(|e| Error::InvalidInput(format!("cannot read DLSS runtime header: {e}")))?;
    if (cfg!(windows) && magic[..2] != *b"MZ") || (cfg!(not(windows)) && magic != *b"\x7fELF") {
        return Err(Error::InvalidInput(
            "DLSS runtime is not a native library for this platform".into(),
        ));
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Quality;
    #[test]
    fn rejects_invalid_dimensions_missing_and_invalid_runtime_before_loading() {
        let folder =
            std::env::temp_dir().join(format!("engine-dlss-options-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("temporary directory");
        let mut options = SessionOptions {
            project_id: "c8091997-e7fa-48f6-8ef7-bf2211936fb5".into(),
            runtime_dir: folder.clone(),
            log_dir: folder.clone(),
            output_size: [0, 100],
            quality: Quality::Quality,
        };
        assert!(matches!(
            validate_options(&options, 4096, &[Feature::SuperResolution]),
            Err(Error::InvalidInput(_))
        ));
        options.output_size = [512, 512];
        let error = validate_options(&options, 4096, &[Feature::RayReconstruction])
            .expect_err("missing RR runtime");
        assert!(matches!(error, Error::Unavailable(msg) if msg.contains("dlssd")));
        assert!(matches!(
            validate_options(&options, 4096, &[Feature::SuperResolution]),
            Err(Error::Unavailable(_))
        ));
        assert!(matches!(
            validate_options(&options, 4096, &[]),
            Err(Error::InvalidInput(_))
        ));
        let fg = [Feature::FrameGeneration];
        let (file, header): (&str, &[u8]) = if cfg!(windows) {
            ("nvngx_dlssg.dll", b"MZ")
        } else {
            ("libnvidia-ngx-dlssg.so.310.9.16", b"\x7fELF")
        };
        let library = folder.join(file);
        assert!(matches!(
            validate_options(&options, 4096, &fg),
            Err(Error::Unavailable(_))
        ));
        std::fs::write(&library, header).expect("test FG header");
        validate_options(&options, 4096, &fg).expect("FG alone needs no SR");
        std::fs::remove_file(library).expect("remove FG header");
        let name = if cfg!(windows) {
            "nvngx_dlss.dll"
        } else {
            "libnvidia-ngx-dlss.so.310.9.16"
        };
        let library = folder.join(name);
        std::fs::write(&library, b"not a native library").expect("test library");
        assert!(matches!(
            validate_options(&options, 4096, &[Feature::SuperResolution]),
            Err(Error::InvalidInput(_))
        ));
        std::fs::remove_file(library).expect("remove test library");
        std::fs::remove_dir(folder).expect("remove temporary directory");
    }
}
