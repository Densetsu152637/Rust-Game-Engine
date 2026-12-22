//! The per-effect report after a camera view rendered.

use super::Effect;
use super::host::RtHost;
use super::shared::{Outcome, lock};
use engine_project::raytracing::{RayTracingReport, RtEffectReport};
use engine_project::rendering3d::RenderPipelineState;
use engine_render_pipeline::ViewReport;
use engine_render_rt::{
    RayTracingTier, RtEffect, RtEffectMode, RtEffectStatus, RtEffectsSettings, RtEffectsStatus,
    RtScene,
};

impl RtHost {
    /// After a camera view rendered: the per-effect report.
    pub fn finish(&mut self, report: &ViewReport) {
        if !self.registered {
            self.report = None;
            return;
        }
        let shared = lock(&self.shared);
        let authored = self.authored.unwrap_or_default();
        let ssr_instead = self.ssr_instead;
        let base = authored.status(&shared.status);
        let status_of = |effect: Effect| {
            let base = match effect {
                Effect::Shadows => &base.shadows,
                Effect::Ao => &base.ambient_occlusion,
                Effect::Reflections => &base.reflections,
                Effect::Gi => &base.diffuse_gi,
            };
            let running = report
                .features
                .get(effect.feature())
                .is_some_and(|state| state.runs());
            let outcome = &shared.outcomes[effect as usize];
            effect_status(effect, outcome, base, &authored, running, ssr_instead)
        };
        let status = RtEffectsStatus {
            shadows: status_of(Effect::Shadows),
            ambient_occlusion: status_of(Effect::Ao),
            reflections: status_of(Effect::Reflections),
            diffuse_gi: status_of(Effect::Gi),
        };
        let stats = shared
            .scene
            .as_ref()
            .map(RtScene::stats)
            .unwrap_or_default();
        let effects = effect_reports(&status, ssr_instead);
        self.report = Some(RayTracingReport {
            state: RenderPipelineState::Rendered,
            tier: match shared.status.tier {
                RayTracingTier::Hardware => "hardware",
                RayTracingTier::Unavailable => "unavailable",
            }
            .into(),
            reason: shared.status.reason.clone(),
            effects,
            blas_count: stats.blas_count,
            instance_count: stats.instance_count,
            triangle_count: stats.triangle_count,
            last_blas_built: shared.last_commit.blas_built,
        });
    }

    /// The effects status in the RT crate's types (for native callers).
    pub fn effects_status(&self) -> Option<RtEffectsStatus> {
        let report = self.report.as_ref()?;
        let effect = |key: &str, effect: RtEffect| {
            let r = report.effects.iter().find(|e| e.effect == key)?;
            Some(RtEffectStatus {
                effect,
                mode: match r.mode.as_str() {
                    "ray_traced" => RtEffectMode::RayTraced,
                    "fallback" => RtEffectMode::Fallback,
                    _ => RtEffectMode::Disabled,
                },
                denoised: r.denoised,
                reason: r.reason.clone(),
            })
        };
        Some(RtEffectsStatus {
            shadows: effect("shadows", RtEffect::Shadows)?,
            ambient_occlusion: effect("ambient_occlusion", RtEffect::AmbientOcclusion)?,
            reflections: effect("reflections", RtEffect::Reflections)?,
            diffuse_gi: effect("diffuse_gi", RtEffect::DiffuseGi)?,
        })
    }
}

/// How `effect` ran in the view, from what its feature recorded (`outcome`)
/// and what the settings and device allow (`base`).
fn effect_status(
    effect: Effect,
    outcome: &Outcome,
    base: &RtEffectStatus,
    authored: &RtEffectsSettings,
    running: bool,
    ssr_instead: bool,
) -> RtEffectStatus {
    let (mode, denoised, reason) = if effect == Effect::Reflections && ssr_instead {
        let why = base
            .reason
            .clone()
            .unwrap_or_else(|| "ray tracing is unavailable".into());
        (
            RtEffectMode::Fallback,
            false,
            Some(format!(
                "screen-space reflections (engine.ssr) are used instead; {why}"
            )),
        )
    } else if outcome.traced {
        (
            RtEffectMode::RayTraced,
            outcome.denoised,
            base.reason.clone(),
        )
    } else if outcome.ran || running {
        let reason = outcome
            .reason
            .clone()
            .or_else(|| base.reason.clone())
            .unwrap_or_else(|| "the effect did not run; using the raster fallback".into());
        (RtEffectMode::Fallback, false, Some(reason))
    } else if effect.enabled(authored) {
        (
            RtEffectMode::Disabled,
            false,
            Some(format!(
                "{} is disabled by Camera3D.render_features",
                effect.feature()
            )),
        )
    } else {
        (
            RtEffectMode::Disabled,
            false,
            Some("disabled in settings".into()),
        )
    };
    RtEffectStatus {
        effect: effect.rt(),
        mode,
        denoised,
        reason: reason.map(|r| engine_render_rt::bounded_reason(&r)),
    }
}

/// The effects' statuses in the project's report types.
fn effect_reports(status: &RtEffectsStatus, ssr_instead: bool) -> Vec<RtEffectReport> {
    [
        (Effect::Shadows, &status.shadows),
        (Effect::Ao, &status.ambient_occlusion),
        (Effect::Reflections, &status.reflections),
        (Effect::Gi, &status.diffuse_gi),
    ]
    .into_iter()
    .map(|(effect, s)| RtEffectReport {
        effect: effect.key().into(),
        mode: match s.mode {
            RtEffectMode::RayTraced => "ray_traced",
            RtEffectMode::Fallback => "fallback",
            RtEffectMode::Disabled => "disabled",
        }
        .into(),
        denoised: s.denoised,
        fallback: (s.mode == RtEffectMode::Fallback).then(|| {
            if effect == Effect::Reflections && ssr_instead {
                "ssr".into()
            } else {
                effect.fallback().into()
            }
        }),
        reason: s.reason.clone(),
    })
    .collect()
}
