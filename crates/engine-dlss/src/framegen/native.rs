//! Frame-generation unsafe boundary: borrowed wgpu-hal handles of private
//! resources passed to native/ngx_dlssg.cpp, which is compiled against
//! NVIDIA's headers. Raw pointers never leave this module.
mod evaluate;
pub(crate) mod setup;
mod target;

use super::{FrameGenerationOptions, FrameGenerationStatus};
use crate::{Context, Error, Result};
use std::{
    ffi::{c_char, c_void},
    ptr::NonNull,
};
use target::Target;

#[cfg(test)]
use super::GenerationFrame;
#[cfg(test)]
use evaluate::native_frame;
#[cfg(test)]
use setup::validate_runtime;

#[cfg(windows)]
type Wide = u16;
#[cfg(not(windows))]
type Wide = u32;

#[repr(C)]
struct Image {
    image: u64,
    view: u64,
    width: u32,
    height: u32,
    format: u32,
}
#[repr(C)]
#[derive(Default)]
struct Caps {
    available: i32,
    needs_updated_driver: i32,
    init_result: i32,
    runtime_missing: i32,
    min_driver_major: u32,
    min_driver_minor: u32,
    multi_frame_max: u32,
}
#[repr(C)]
struct NativeFrame {
    view_to_clip: [f32; 16],
    clip_to_view: [f32; 16],
    clip_to_lens_clip: [f32; 16],
    clip_to_prev_clip: [f32; 16],
    prev_clip_to_clip: [f32; 16],
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    pinhole: [f32; 2],
    position: [f32; 3],
    up: [f32; 3],
    right: [f32; 3],
    forward: [f32; 3],
    near_plane: f32,
    far_plane: f32,
    fov: f32,
    aspect: f32,
    reset: u32,
    depth_inverted: u32,
    camera_motion_included: u32,
    hdr: u32,
    orthographic: u32,
    non_game: u32,
    multi_frame_count: u32,
    multi_frame_index: u32,
    frame_id: u64,
}
#[repr(C)]
struct Resources {
    images: [Image; 7],
    disable_buffer: u64,
    disable_size: u32,
    render_size: [u32; 2],
}
unsafe extern "C" {
    fn engine_ngx_api_version() -> u32;
    fn engine_ngx_create_fg(
        context: *mut c_void,
        width: u32,
        height: u32,
        render_width: u32,
        render_height: u32,
        format: u32,
        hudless: u32,
        ui_alpha: u32,
        output_real: u32,
        dynamic_resolution: u32,
        out: *mut *mut c_void,
        caps: *mut Caps,
    ) -> u32;
    fn engine_ngx_create_fg_feature(generator: *mut c_void, command: u64) -> u32;
    fn engine_ngx_evaluate_fg(
        generator: *mut c_void,
        command: u64,
        resources: *const Resources,
        frame: *const NativeFrame,
    ) -> u32;
    fn engine_ngx_fg_multi_frame_max(generator: *mut c_void) -> u32;
    fn engine_ngx_fg_missing_extension(
        instance: u64,
        physical: u64,
        project: *const c_char,
        logs: *const Wide,
        plugins: *const Wide,
        instance_extensions: *const *const c_char,
        instance_count: u32,
        device_extensions: *const *const c_char,
        device_count: u32,
        missing: *mut c_char,
        missing_capacity: u32,
    ) -> u32;
    fn engine_ngx_close_fg(generator: *mut c_void);
}

struct Bridge(NonNull<c_void>);
impl Drop for Bridge {
    fn drop(&mut self) {
        // SAFETY: sole owner; FrameGenerator::drop waited for all submitted
        // work, and the retained Context keeps NGX initialized until after.
        unsafe { engine_ngx_close_fg(self.0.as_ptr()) }
    }
}

const BACKBUFFER: usize = 0;
const DEPTH: usize = 1;
const MOTION: usize = 2;
const HUDLESS: usize = 3;
const OUTPUT: usize = 4;
const ALPHA: usize = 5;
const REAL: usize = 6;
const DISABLE_SIZE: u64 = 4;
/// Written before every evaluation. NGX writes zero (interpolated) or a
/// nonzero first byte (disabled); an intact sentinel means "not reported".
const DISABLE_SENTINEL: [u8; DISABLE_SIZE as usize] = [0xff; DISABLE_SIZE as usize];

/// A thread-confined NGX DLSS Frame Generation feature with private native
/// resources. Every evaluation copies caller inputs into private textures,
/// records NGX, copies the generated frame into the caller's texture, then
/// retains the batch until flag readback completes. Presentation and pacing remain the caller's job.
/// Size, format or HUD-less changes require a new generator.
#[must_use]
pub struct FrameGenerator {
    bridge: Bridge,
    device: wgpu::Device,
    queue: wgpu::Queue,
    targets: [Target; 7],
    disable: wgpu::Buffer,
    readback: wgpu::Buffer,
    pending: Option<evaluate::Pending>,
    options: FrameGenerationOptions,
    status: FrameGenerationStatus,
    failure: Option<Error>,
    history: bool,
    /// Reset decision of the current real-frame pair, shared by its indices.
    pair_reset: bool,
    /// OutputDisableInterpolation decision of the current pair. NGX 310.9.16
    /// was observed to write it only on index 1; later indices inherit it.
    pair_disabled: Option<bool>,
    frame_id: u64,
    last: Option<super::Interpolation>,
    context: Context,
}
impl FrameGenerator {
    /// The shared runtime this generator retains.
    pub fn context(&self) -> &Context {
        &self.context
    }
    /// Device, driver, size and evaluation facts.
    pub fn status(&self) -> &FrameGenerationStatus {
        &self.status
    }
}
impl Drop for FrameGenerator {
    fn drop(&mut self) {
        // NGX feature objects cannot be released while GPU work uses them.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
    }
}

/// Official runtime file NGX loads for DLSS-G. Linux packaging of DLSS-G is not
/// validated here; NGX reports a missing runtime through FeatureInitResult.
const FG_RUNTIME: &str = if cfg!(windows) {
    "nvngx_dlssg.dll"
} else {
    "the NGX DLSS-G library"
};
fn extent(size: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    }
}
fn check(operation: &'static str, code: u32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Native { operation, code })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(windows)]
    fn rejects_missing_and_malformed_frame_generation_runtime() {
        let folder =
            std::env::temp_dir().join(format!("engine-dlss-fg-runtime-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("temporary directory");
        let error = validate_runtime(&folder).expect_err("missing runtime");
        assert!(matches!(&error, Error::Unavailable(m) if m.contains("nvngx_dlssg.dll")));
        let library = folder.join("nvngx_dlssg.dll");
        std::fs::write(&library, b"not a library").expect("test library");
        assert!(matches!(
            validate_runtime(&folder),
            Err(Error::InvalidInput(_))
        ));
        std::fs::remove_file(library).expect("remove test library");
        std::fs::remove_dir(folder).expect("remove temporary directory");
    }
    #[test]
    fn native_frame_flattens_rows_and_carries_flags() {
        let mut frame = GenerationFrame::default();
        frame.camera.clip_to_prev_clip[1][2] = 7.;
        frame.not_rendering_game_frames = true;
        frame.hdr = true;
        frame.interpolation = crate::Interpolation { index: 2, count: 3 };
        let native = native_frame(&frame, true, 9);
        assert_eq!(native.clip_to_prev_clip[6], 7.);
        assert_eq!(native.reset, 1);
        assert_eq!((native.multi_frame_index, native.multi_frame_count), (2, 3));
        assert_eq!(native.frame_id, 9);
        assert_eq!((native.non_game, native.hdr), (1, 1));
    }
}
