//! An uninhabited session keeps the optional API usable without an installed SDK.
use crate::{Error, Frame, Result, SessionOptions, Status};
/// Uninhabited stand-in for the SDK-enabled shared NGX runtime.
#[derive(Clone)]
#[must_use]
pub enum Context {}
impl Context {
    /// Unavailable constructor.
    /// Same API as the SDK-enabled context constructor.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unavailable`] in this build.
    pub fn new(_: &wgpu::Device, _: &wgpu::Queue, _: &SessionOptions) -> Result<Self> {
        Err(unavailable())
    }
    /// Open an FG-only context.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unavailable`] in this build.
    pub fn for_frame_generation(
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &SessionOptions,
    ) -> Result<Self> {
        Err(unavailable())
    }
    /// Device of the runtime.
    pub fn device(&self) -> &wgpu::Device {
        match *self {}
    }
    /// Queue of the runtime.
    pub fn queue(&self) -> &wgpu::Queue {
        match *self {}
    }
    /// Vulkan physical device name.
    pub fn device_name(&self) -> &str {
        match *self {}
    }
    /// Vulkan driver version.
    pub fn driver_version(&self) -> u32 {
        match *self {}
    }
}
/// Uninhabited stand-in for the SDK-enabled SR session.
#[must_use]
pub enum Session {}
impl Session {
    pub(crate) fn reconstruction(
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: SessionOptions,
    ) -> Result<Self> {
        Err(Error::Unavailable(
            "Ray Reconstruction adapter not built".into(),
        ))
    }
    pub(crate) fn last_rr_reset(&self) -> Option<bool> {
        match *self {}
    }
    pub(crate) fn reconstruction_inputs(&self) -> [&wgpu::TextureView; 6] {
        match *self {}
    }
    pub(crate) fn evaluate_reconstruction(&mut self, _: crate::ReconstructionFrame) -> Result<()> {
        match *self {}
    }
    /// Unavailable constructor.
    /// Same device/queue/lifetime contract as the SDK-enabled constructor.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unavailable`] in this build.
    pub fn new(_: &wgpu::Device, _: &wgpu::Queue, _: SessionOptions) -> Result<Self> {
        Err(unavailable())
    }
    /// Cannot be called: no [`Context`] exists.
    ///
    /// # Errors
    ///
    /// None; no value of [`Context`] exists.
    pub fn with_context(context: Context, _: [u32; 2], _: crate::Quality) -> Result<Self> {
        match context {}
    }
    /// The shared runtime.
    pub fn context(&self) -> &Context {
        match *self {}
    }
    /// Session facts.
    pub fn status(&self) -> &Status {
        match *self {}
    }
    /// Color, depth and motion input views.
    pub fn inputs(&self) -> [&wgpu::TextureView; 3] {
        match *self {}
    }
    /// Output view.
    pub fn output(&self) -> &wgpu::TextureView {
        match *self {}
    }
    /// Output texture.
    pub fn output_texture(&self) -> &wgpu::Texture {
        match *self {}
    }
    /// Cannot be called: no session exists.
    ///
    /// # Errors
    ///
    /// None; no value of [`Session`] exists.
    pub fn evaluate(&mut self, _: Frame) -> Result<()> {
        match *self {}
    }
}
/// Unavailable device creation.
///
/// # Errors
///
/// Always [`Error::Unavailable`] in this build.
pub fn create_device(
    _: &wgpu::Adapter,
    _: &wgpu::DeviceDescriptor<'_>,
    _: &SessionOptions,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    Err(unavailable())
}
fn unavailable() -> Error {
    Error::Unavailable("NGX adapter unavailable: build with official SDK on Windows/Linux".into())
}
/// Unavailable device creation.
///
/// # Errors
///
/// Always [`Error::Unavailable`] in this build.
pub fn create_device_for_features(
    _: &wgpu::Adapter,
    _: &wgpu::DeviceDescriptor<'_>,
    _: &SessionOptions,
    _: &[crate::Feature],
) -> Result<(wgpu::Device, wgpu::Queue)> {
    Err(unavailable())
}

/// Unavailable FG adapter with the SDK-enabled generator's API.
#[must_use]
pub enum FrameGenerator {}
impl FrameGenerator {
    /// Unavailable constructor.
    ///
    /// # Errors
    ///
    /// Always [`Error::Unavailable`] in this build.
    pub fn new(
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &SessionOptions,
        _: crate::FrameGenerationOptions,
    ) -> Result<Self> {
        Err(frame_generation_unavailable())
    }
    /// Cannot be called: no [`Context`] exists.
    ///
    /// # Errors
    ///
    /// None; no value of [`Context`] exists.
    pub fn with_context(
        context: Context,
        _: &SessionOptions,
        _: crate::FrameGenerationOptions,
    ) -> Result<Self> {
        match context {}
    }
    /// The shared runtime.
    pub fn context(&self) -> &Context {
        match *self {}
    }
    /// Generator facts.
    pub fn status(&self) -> &crate::FrameGenerationStatus {
        match *self {}
    }
    /// No generator exists without the SDK.
    ///
    /// # Errors
    ///
    /// Unreachable on this build.
    pub fn submit_pair(
        &mut self,
        _: &crate::GenerationInputs<'_>,
        _: &crate::GenerationFrame,
        _: &[&wgpu::Texture],
    ) -> Result<()> {
        match *self {}
    }
    /// No generator exists without the SDK.
    ///
    /// # Errors
    ///
    /// Unreachable on this build.
    pub fn poll_pair(&mut self) -> Result<Option<Vec<crate::Generated>>> {
        match *self {}
    }
    /// No generator exists without the SDK.
    ///
    /// # Errors
    ///
    /// Unreachable on this build.
    pub fn wait_pair(&mut self) -> Result<Vec<crate::Generated>> {
        match *self {}
    }
    /// Cannot be called: no generator exists.
    ///
    /// # Errors
    ///
    /// None; no value of [`FrameGenerator`] exists.
    pub fn evaluate(
        &mut self,
        _: &crate::GenerationInputs<'_>,
        _: &crate::GenerationFrame,
        _: &wgpu::Texture,
    ) -> Result<crate::Generated> {
        match *self {}
    }
}
fn frame_generation_unavailable() -> Error {
    Error::Unavailable(
        "NGX DLSS Frame Generation unavailable: this build has no official DLSS SDK \
         (set NGX_SDK_DIR and VULKAN_HEADERS_DIR on Windows/Linux)"
            .into(),
    )
}
