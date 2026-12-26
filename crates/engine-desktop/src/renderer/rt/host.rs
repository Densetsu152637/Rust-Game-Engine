//! [`RtHost`], the renderer's handle on the RT tier, and the work before a
//! camera view renders.

use super::feature::RtFeature;
use super::shared::{FrameInputs, Shared, lock};
use super::{Effect, effects_settings};
use crate::error::{Context, Result};
use engine_project::raytracing::RayTracingReport;
use engine_project::rendering3d::SceneRenderFrame;
use engine_render_pipeline::{
    FeatureRegistry, GpuContext, LightList, LightShape, ScenePipeline, SsrSettings, ViewData, names,
};
use engine_render_rt::{RayTracingStatus, RtDevice, RtEffectsSettings, RtLighting};
use std::sync::{Arc, Mutex};

/// Whether an `engine.rt.reflections` request is withdrawn from a view so
/// screen-space reflections can run in its place: the request exists, the RT
/// device is unavailable, and `engine.ssr` will actually run for the view
/// (settings present with a positive intensity and no explicit
/// `render_features["engine.ssr"] = false`). Anything weaker would leave the
/// view with neither effect.
pub(super) fn withdraws_reflections(
    ssr: Option<&SsrSettings>,
    ssr_feature: Option<bool>,
    reflections_requested: bool,
    rt_unavailable: bool,
) -> bool {
    let ssr_runs =
        ssr.is_some_and(|settings| settings.intensity > 0.0) && ssr_feature != Some(false);
    reflections_requested && rt_unavailable && ssr_runs
}

/// The renderer's RT tier: device, scene sync, features and status.
pub(crate) struct RtHost {
    pub(super) shared: Arc<Mutex<Shared>>,
    pub(super) registered: bool,
    pub(super) attempted: bool,
    pub(super) serial: u64,
    /// Authored settings of the frame being rendered.
    pub(super) authored: Option<RtEffectsSettings>,
    /// The frame's reflections request was withdrawn because the RT device is
    /// unavailable and screen-space reflections will run in the view, instead of an RT feature that could only fall back.
    pub(super) ssr_instead: bool,
    pub(super) report: Option<RayTracingReport>,
}

impl Default for RtHost {
    fn default() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared::new())),
            registered: false,
            attempted: false,
            serial: 0,
            authored: None,
            ssr_instead: false,
            report: None,
        }
    }
}

impl RtHost {
    /// Record why the device was created without the RT request: the
    /// effects then fall back with this reason instead of probing the device.
    pub fn set_unavailable(&mut self, status: RayTracingStatus) {
        self.attempted = true;
        lock(&self.shared).status = status;
    }

    /// The last camera view's report; `None` while no frame used RT.
    pub fn report(&self) -> Option<&RayTracingReport> {
        self.report.as_ref()
    }

    /// Before `render_view`: map the authored settings, enable the features
    /// of enabled effects in `view`, create the RT device once, sync the
    /// scene and publish the frame inputs.
    ///
    /// # Errors
    ///
    /// Returns an error if registering the `engine.rt` features fails.
    pub fn prepare(
        &mut self,
        gpu: &GpuContext,
        pipeline: &mut ScenePipeline,
        frame: &SceneRenderFrame,
        lights: &LightList,
        view: &mut ViewData,
    ) -> Result<()> {
        let authored = frame.ray_tracing.as_ref().map(effects_settings);
        if let Some(settings) = &authored {
            for effect in Effect::ALL {
                if effect.enabled(settings) {
                    view.features
                        .0
                        .entry(effect.feature().to_owned())
                        .or_insert(true);
                }
            }
        }
        let mut wanted: Vec<Effect> = Effect::ALL
            .into_iter()
            .filter(|e| view.features.get(e.feature()) == Some(true))
            .collect();
        self.authored = authored;
        self.ssr_instead = false;
        if wanted.is_empty() && !self.registered {
            return Ok(());
        }
        if !self.registered {
            let mut registry = FeatureRegistry::default();
            for effect in Effect::ALL {
                registry.register_engine(RtFeature {
                    effect,
                    shared: self.shared.clone(),
                })?;
            }
            pipeline
                .add_features(registry)
                .context("registering the engine.rt features")?;
            self.registered = true;
        }
        let mut shared = lock(&self.shared);
        if !wanted.is_empty() && !self.attempted {
            self.attempted = true;
            match RtDevice::new(&gpu.adapter, &gpu.device, &gpu.queue) {
                Ok(rt) => {
                    let rt = Arc::new(rt);
                    shared.status = rt.status();
                    let lost = rt.clone();
                    gpu.on_device_lost(move |message| lost.report_device_lost(message));
                    shared.rt = Some(rt);
                }
                Err(status) => shared.status = status,
            }
        }
        // An RT reflection request supersedes `engine.ssr` in the registry, but
        // without a device the effect can only fall back to nothing. Hand the
        // view to screen-space reflections instead of losing both.
        if withdraws_reflections(
            view.ssr.as_ref(),
            view.features.get(names::SSR),
            wanted.contains(&Effect::Reflections),
            self.attempted && shared.rt.is_none(),
        ) {
            wanted.retain(|e| *e != Effect::Reflections);
            view.features.set(Effect::Reflections.feature(), false);
            self.ssr_instead = true;
        }
        if !wanted.is_empty() {
            shared.sync_scene(frame);
            if (shared.observer.is_some() || shared.reconstruction.is_some())
                && shared.hardware_blocker().is_none()
            {
                view.features
                    .0
                    .entry(names::RT_GUIDES.to_owned())
                    .or_insert(true);
            }
        }
        let mut settings = authored.unwrap_or_default();
        for effect in Effect::ALL {
            effect.set_enabled(&mut settings, wanted.contains(&effect));
        }
        let sun = lights
            .lights
            .iter()
            .find(|l| matches!(l.shape, LightShape::Directional));
        let ambient = view.ambient.to_array();
        let lighting = RtLighting {
            sun_direction: sun.map_or([0.0, 1.0, 0.0], |l| (-l.direction).to_array()),
            sun_illuminance: sun.map_or([0.0; 3], |l| (l.color * l.intensity).to_array()),
            sky_zenith: ambient,
            sky_horizon: ambient,
        };
        self.serial += 1;
        shared.frame = Some(FrameInputs {
            settings,
            lighting,
            sun: sun.map(|l| (-l.direction).to_array()),
            serial: self.serial,
        });
        shared.outcomes = Default::default();
        Ok(())
    }
}
