//! Mapping of the authored settings and the request for the RT device
//! features.

use engine_project::raytracing::RayTracing;
use engine_project::rendering3d::SceneRenderFrame;
use engine_render_pipeline::GpuContext;
use engine_render_rt::{
    RayTracingStatus, RayTracingTier, RtEffectsSettings, RtFeatureRequest, RtUnavailableCause,
};

/// `RayTracing` (authored) as the RT crate's settings: the same fields.
pub fn effects_settings(authored: &RayTracing) -> RtEffectsSettings {
    let mut s = RtEffectsSettings::default();
    let a = authored;
    s.shadows.enabled = a.shadows.enabled;
    s.shadows.sun_angular_radius = a.shadows.sun_angular_radius;
    s.shadows.samples_per_pixel = a.shadows.samples_per_pixel;
    s.shadows.normal_bias = a.shadows.normal_bias;
    s.shadows.max_distance = a.shadows.max_distance;
    s.shadows.denoise = a.shadows.denoise;
    s.ambient_occlusion.enabled = a.ambient_occlusion.enabled;
    s.ambient_occlusion.radius = a.ambient_occlusion.radius;
    s.ambient_occlusion.rays_per_pixel = a.ambient_occlusion.rays_per_pixel;
    s.ambient_occlusion.normal_bias = a.ambient_occlusion.normal_bias;
    s.ambient_occlusion.denoise = a.ambient_occlusion.denoise;
    s.reflections.enabled = a.reflections.enabled;
    s.reflections.roughness_cutoff = a.reflections.roughness_cutoff;
    s.reflections.max_distance = a.reflections.max_distance;
    s.reflections.normal_bias = a.reflections.normal_bias;
    s.reflections.denoise = a.reflections.denoise;
    s.diffuse_gi.enabled = a.diffuse_gi.enabled;
    s.diffuse_gi.bounces = a.diffuse_gi.bounces;
    s.diffuse_gi.rays_per_pixel = a.diffuse_gi.rays_per_pixel;
    s.diffuse_gi.max_distance = a.diffuse_gi.max_distance;
    s.diffuse_gi.normal_bias = a.diffuse_gi.normal_bias;
    s.diffuse_gi.denoise = a.diffuse_gi.denoise;
    let d = &a.denoiser;
    s.denoiser.atrous_iterations = d.atrous_iterations;
    s.denoiser.max_history_length = d.max_history_length;
    s.denoiser.reprojection_depth_tolerance = d.reprojection_depth_tolerance;
    s.denoiser.reprojection_normal_threshold = d.reprojection_normal_threshold;
    s.denoiser.phi_depth = d.phi_depth;
    s.denoiser.phi_normal = d.phi_normal;
    s.denoiser.phi_luminance = d.phi_luminance;
    s.denoiser.min_history_for_temporal_variance = d.min_history_for_temporal_variance;
    s
}

/// Add the `engine-render-rt` request to `options` for `adapter` (the device
/// hook of docs/rendering-architecture.md). `Err` says why the adapter
/// cannot run the hardware tier; the device is then created without it and
/// the effects report that reason when they fall back.
///
/// # Errors
///
/// Returns the [`RayTracingStatus`] saying why the adapter cannot run the hardware
/// tier, or why the device request was rejected.
pub fn request_ray_tracing(
    options: &mut engine_render_wgpu::WgpuOptions,
    adapter: &wgpu::Adapter,
) -> std::result::Result<(), RayTracingStatus> {
    let request = RtFeatureRequest::for_adapter(adapter)?;
    let mut limits = wgpu::Limits::default();
    request.merge_limits(&mut limits);
    options
        .requirements
        .request(
            engine_render_pipeline::DeviceFeatureRequest::new("engine-render-rt")
                .require(request.features)
                .with_limits(limits)
                .with_experimental(request.experimental),
        )
        .map_err(|reason| unavailable(RtUnavailableCause::DeviceRequestFailed, reason.to_string()))
}

/// When `frame`'s camera enables a `RayTracing` effect, add the RT request
/// for the adapter `instance` would pick (for `surface`) to `options` before
/// the device is created. `None` when nothing requests ray tracing; pass the
/// result to [`crate::GpuRenderer::note_ray_tracing_request`].
pub async fn prepare_ray_tracing(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
    options: &mut engine_render_wgpu::WgpuOptions,
    frame: &SceneRenderFrame,
) -> Option<std::result::Result<(), RayTracingStatus>> {
    let camera_wants = frame
        .camera3d
        .as_ref()
        .and(frame.ray_tracing.as_ref())
        .is_some_and(RayTracing::any_enabled);
    if !camera_wants {
        return None;
    }
    let adapter = match GpuContext::request_adapter(instance, surface, options).await {
        Ok(adapter) => adapter,
        Err(error) => {
            return Some(Err(unavailable(
                RtUnavailableCause::NoAdapter,
                format!("{error:#}"),
            )));
        }
    };
    Some(request_ray_tracing(options, &adapter))
}

pub(super) fn unavailable(
    cause: RtUnavailableCause,
    reason: impl Into<String>,
) -> RayTracingStatus {
    RayTracingStatus {
        tier: RayTracingTier::Unavailable,
        cause: Some(cause),
        reason: Some(engine_render_rt::bounded_reason(&reason.into())),
        adapter: None,
    }
}
