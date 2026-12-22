//! Renderer status reports: lighting and pipeline status of a view, the
//! headless preview and the frame generation fallback reason.

use crate::error::Result;
use engine_project::lights::LightingStatus;
use engine_project::rendering3d::{RenderFeatureView, RenderPipelineState, RenderPipelineStatus};
use engine_render_pipeline::atmosphere::AtmosphereControls;
use engine_render_pipeline::clouds::CloudControls;
use engine_render_pipeline::fog::FogControls;
use engine_render_pipeline::{FeatureOverrides, LightingReport, PipelineFeatures, ViewReport};
use engine_render_post_effects::{
    DepthOfFieldFeature, MotionBlurFeature, PostEffects, SpatialAaFeature, TemporalControls,
    TemporalResolveFeature,
};

/// The lighting status of a view report (bounded: at most four reasons).
pub(super) fn lighting_status_of(report: &LightingReport, authored: usize) -> LightingStatus {
    let stats = report.cluster_stats;
    LightingStatus {
        state: RenderPipelineState::Rendered,
        authored: authored as u64,
        submitted: report.submitted as u64,
        culled: report.culled as u64,
        over_budget: report.over_budget as u64,
        directional: report.directional as u64,
        local: report.local as u64,
        cluster_mode: report.cluster_mode.name().into(),
        clustered: report.clustered as u64,
        cluster_dims: report.cluster_dims,
        cluster_overflowed: stats.map(|s| s.overflowed_clusters),
        cluster_longest_list: stats.map(|s| s.longest_list),
        cluster_gpu_ms: stats
            .and_then(|s| s.gpu_nanoseconds)
            .map(|ns| ns as f64 / 1.0e6),
        shadows_enabled: report.shadows_enabled,
        shadowed_lights: report.shadowed_lights as u64,
        shadow_views: report.shadow_views as u64,
        shadow_dropped: report.shadow_dropped as u64,
        atlas_page_size: report.atlas_page_size,
        atlas_pages: report.atlas_pages,
        atlas_texels_used: report.atlas_texels_used,
        atlas_texels_capacity: report.atlas_texels_capacity,
        overflow: report
            .overflow
            .iter()
            .map(|r| engine_project::rendering3d::bounded_upscaler_reason(r))
            .collect(),
    }
}

/// The status of a view report, bounded for snapshots.
pub(super) fn status_of(
    report: &ViewReport,
    state: RenderPipelineState,
    overrides: &std::collections::BTreeMap<String, bool>,
) -> RenderPipelineStatus {
    RenderPipelineStatus {
        state,
        overrides: overrides.clone(),
        features: report
            .features
            .states
            .iter()
            .take(engine_project::rendering3d::MAX_REPORTED_RENDER_FEATURES)
            .map(|s| RenderFeatureView {
                name: s.name.clone(),
                stage: s.stage.name().into(),
                enabled: s.enabled,
                source: s.source.name().into(),
                activity: s.activity.name().into(),
            })
            .collect(),
        unknown_overrides: report.features.unknown.clone(),
        draws: report.draws as u64,
        draw_calls: report.draw_calls as u64,
        instances: report.instances as u64,
    }
}

/// The status a renderer would report for `overrides` without rendering
/// (headless runs): built-in features plus `features`, resolved for the view.
///
/// # Errors
///
/// Returns an error if building the feature registry fails, for example on a feature
/// name clash.
pub fn preview_pipeline_status(
    features: Option<&PipelineFeatures>,
    overrides: &std::collections::BTreeMap<String, bool>,
) -> Result<RenderPipelineStatus> {
    let mut registry = engine_render_pipeline::builtin_registry()?;
    registry.register(DepthOfFieldFeature::new(PostEffects::default()))?;
    registry.register(MotionBlurFeature::new(PostEffects::default()))?;
    registry.register(SpatialAaFeature::new(PostEffects::default()))?;
    registry.register(TemporalResolveFeature::new(TemporalControls::default()))?;
    engine_render_pipeline::atmosphere::register_features(
        &mut registry,
        &AtmosphereControls::default(),
    )?;
    engine_render_pipeline::fog::register_features(&mut registry, &FogControls::default())?;
    engine_render_pipeline::clouds::register_features(&mut registry, &CloudControls::default())?;
    if let Some(features) = features {
        registry.absorb(features.0.descriptor_copy()?)?;
    }
    let mut effective = FeatureOverrides(overrides.clone());
    engine_render_pipeline::atmosphere::enable_surface_inputs(&registry, &mut effective);
    let resolved = registry.resolve(&effective);
    let report = ViewReport {
        features: resolved,
        ..Default::default()
    };
    Ok(status_of(
        &report,
        RenderPipelineState::NotRendered,
        overrides,
    ))
}

/// Why `AutoTemporal` rendered natively under DLSS Frame Generation, keeping
/// the specific reason Super Resolution could not run when there is one.
#[cfg(any(feature = "dlss", test))]
pub(super) fn auto_temporal_framegen_reason(prior: Option<&str>) -> String {
    const NOTE: &str = concat!(
        "the native temporal resolve does not run under DLSS Frame ",
        "Generation, so the scene rendered natively"
    );
    match prior {
        Some(prior) => format!("{prior}; {NOTE}"),
        None => format!("Super Resolution was unavailable and {NOTE}"),
    }
}
