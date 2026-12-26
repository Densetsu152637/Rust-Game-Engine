//! One scene view's frame, split into stages: validation, feature
//! resolution, CPU preparation, scene stages, host upscale, output stages,
//! commit and late presentation.

use super::view_stages::{FrameRecord, StageRun, run_stage};
use super::view_targets::{begin_record, scene_targets};
use super::{
    HostStages, HostUpscale, OVERLAY_ONLY, SceneFrame, ScenePipeline, SceneTextures, ViewReport,
    ViewState, finish_presentation, names,
};
use crate::builtin::mesh::MeshPreparation;
use crate::builtin::passes::{OutputJob, OutputPass};
use crate::context::{HdrSource, OutputTarget};
use crate::error::{Context, Result, ensure};
use crate::feature::{
    Activity, FeatureBody, FeatureNeeds, FeatureRegistry, ResolvedFeatures, Stage,
};
use crate::lighting::LightingFrame;
use crate::overlay::{PresentationFrame, run_presentation};
use crate::shadows::ShadowAtlasConfig;
use crate::ssr::SsrSettings;
use crate::targets::FrameTargets;
use crate::view::{Presentation, ViewData, ViewId, Viewport};
use crate::visibility::{
    MAX_INDIRECT_BATCHES, MAX_INDIRECT_INSTANCES, MeshVisibility, VisibilityReport,
};
use glam::Mat4;
use std::borrow::Cow;

/// Stages encoded before the host upscale hook, in order.
const SCENE_STAGES: [Stage; 9] = [
    Stage::Prepare,
    Stage::Shadow,
    Stage::Prepass,
    Stage::OccluderDepth,
    Stage::Visibility,
    Stage::Opaque,
    Stage::Sky,
    Stage::OpaqueEffects,
    Stage::Transparent,
];

impl ScenePipeline {
    /// Opt-in camera visibility input, in exact `frame.meshes` order. Without
    /// metadata the legacy direct path remains active, even when a camera
    /// requests the disabled-by-default Hi-Z feature.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::render_view`], plus [`Error::Invalid`](crate::Error::Invalid)
    /// for visibility metadata that does not match `frame.meshes`.
    ///
    /// # Panics
    ///
    /// The panics of [`Self::render_view`].
    pub fn render_view_with_visibility(
        &mut self,
        frame: &SceneFrame<'_>,
        target: &OutputTarget,
        host: &mut dyn HostStages,
        visibility: Option<&[MeshVisibility]>,
    ) -> Result<ViewReport> {
        validate_view_frame(frame, target)?;
        let (resolved, ssr, needs) = self.resolve_view_features(frame.view);
        let ScenePipeline {
            gpu,
            layouts,
            registry,
            mesh,
            hiz,
            output,
            composite_copy,
            upscale,
            ssr: ssr_pass,
            views,
            next_evaluation_id,
            indirect,
            shadow_alignment,
            shadow_culling,
            shadow_timing,
            lighting,
            atlas,
            ..
        } = self;
        let state = views
            .entry(frame.view.id)
            .or_insert_with(|| ViewState::new(gpu, layouts, lighting));
        *next_evaluation_id = next_evaluation_id
            .checked_add(1)
            .context("scene evaluation ID exhausted")?;
        let evaluation_id = *next_evaluation_id;
        let effective_view = begin_attempt(state, registry, frame.view);
        let view: &ViewData = &effective_view;
        let mut run = StageRun {
            gpu,
            layouts,
            registry,
            mesh,
            hiz: hiz.as_ref(),
            output,
            upscale,
            ssr_pass,
            shadow_alignment: *shadow_alignment,
            lighting,
            state,
            view,
            frame,
            needs,
            ssr,
            decal_material: resolved.is_enabled(names::DECALS_MATERIAL),
            // Material decals are evaluated at Opaque. The prepass would
            // otherwise read the previous frame's decal texture.
            guides: resolved.is_enabled(names::RT_GUIDES)
                && resolved.is_enabled(names::NORMALS)
                && resolved.is_enabled(names::OPAQUE)
                && !resolved.is_enabled(names::DECALS_MATERIAL),
        };
        let indirect = indirect.get(&view.id).map(|scene| scene.as_ref());
        prepare_meshes(&mut run, indirect, visibility, &resolved, *shadow_culling)?;
        plan_hiz(&mut run, &resolved, visibility);
        let targets = scene_targets(&mut run);
        let light_count = match prepare_lighting(&mut run, &targets, &resolved, *atlas) {
            Ok(count) => count,
            Err(error) => {
                abort_run(&mut run);
                run.state.targets = Some(targets);
                return Err(error);
            }
        };
        run.state.shadow_work.profile(run.gpu, *shadow_timing);
        let current = write_view_uniform(&mut run, light_count);
        let (mut record, mut encoder) = begin_record(&mut run, target, targets, resolved);
        let decision = match run_scene_stages(&mut run, &mut encoder, &mut record, host) {
            Ok(decision) => decision,
            Err(error) => {
                abort_record(&mut run, &mut record);
                return Err(error);
            }
        };
        if let HostUpscale::Abort = decision {
            return Ok(aborted_report(&mut run, record, evaluation_id));
        }
        apply_upscale_decision(&mut record, decision);
        if let Err(error) = run_output_stages(&mut run, &mut encoder, &mut record) {
            abort_record(&mut run, &mut record);
            return Err(error);
        }
        commit_scene(&mut run, encoder, &mut record, evaluation_id, current);
        let presented = late_presentation(&mut run, composite_copy, &mut record, target, host);
        retain_outputs(&mut run, &mut record);
        presented?;
        Ok(final_report(&mut run, record, evaluation_id))
    }

    /// The view's effective features: overrides implied by its settings,
    /// resolved against the registry, plus the traced SSR settings and the
    /// optional inputs the frame produces.
    fn resolve_view_features(
        &self,
        view: &ViewData,
    ) -> (ResolvedFeatures, Option<SsrSettings>, FeatureNeeds) {
        // Post settings turn the post stack on unless the view says otherwise.
        let mut overrides = view.features.clone();
        if view.post.is_some() {
            for name in [names::POST, names::TONEMAP] {
                overrides.0.entry(name.to_owned()).or_insert(true);
            }
        }
        if view.ssr.is_some() {
            overrides.0.entry(names::SSR.to_owned()).or_insert(true);
        }
        // Decals turn their passes on unless the view says otherwise. Without
        // `engine.decals` their normals and roughness are off too.
        if !view.decals.is_empty() {
            let decals = *overrides.0.entry(names::DECALS.to_owned()).or_insert(true);
            if view.decals.iter().any(crate::Decal::changes_material) {
                let material = overrides
                    .0
                    .entry(names::DECALS_MATERIAL.to_owned())
                    .or_insert(true);
                *material &= decals;
            }
        }
        // Particles draw while any emitter has spawned, unless the view says otherwise.
        if self.particles.has_particles() {
            overrides
                .0
                .entry(names::PARTICLES.to_owned())
                .or_insert(true);
        }
        // An atmosphere lights surfaces and tints blended ones unless the view says
        // otherwise.
        crate::atmosphere::enable_surface_inputs(&self.registry, &mut overrides);
        let resolved = self.registry.resolve(&overrides);
        if !resolved.is_enabled(names::DECALS)
            && let Ok(mut reports) = self.decals.reports.lock()
        {
            reports.remove(&view.id);
        }
        if !resolved.is_enabled(names::PARTICLES) {
            self.particles.forget_view(view.id);
        }
        // The traced settings of a view that runs screen-space reflections;
        // zero intensity runs neither the surface-material pass nor the trace.
        let ssr = resolved
            .is_enabled(names::SSR)
            .then(|| view.ssr.unwrap_or_default())
            .filter(|settings| settings.intensity > 0.0);
        let needs = self.registry.needs(&resolved).union(view.host_needs);
        (resolved, ssr, needs)
    }
}

/// Invalid view, light or target data fails before any state changes.
fn validate_view_frame(frame: &SceneFrame<'_>, target: &OutputTarget) -> Result<()> {
    let view = frame.view;
    view.validate()?;
    frame.lights.validate()?;
    ensure!(
        view.id != OVERLAY_ONLY,
        "view id {} is reserved",
        OVERLAY_ONLY.0
    );
    let v = target.viewport;
    ensure!(
        v.width == view.output_size[0]
            && v.height == view.output_size[1]
            && v.x + v.width <= target.size[0]
            && v.y + v.height <= target.size[1],
        "the target viewport must lie inside the target and match the view's output size"
    );
    if let Some(post) = &view.post {
        post.validate()?;
    }
    Ok(())
}

/// Start a scene evaluation attempt: forget the retained outputs of the last
/// one and return the effective view, whose history resets after a resize or
/// an aborted attempt. Only a view that must reset without asking is copied
/// here; [`commit_scene`] still copies the view of every committed frame.
fn begin_attempt<'v>(
    state: &mut ViewState,
    registry: &mut FeatureRegistry,
    view: &'v ViewData,
) -> Cow<'v, ViewData> {
    let resized = state.targets.as_ref().is_some_and(|targets| {
        targets.render_size != view.render_size || targets.output_size != view.output_size
    });
    state.scene_readable = false;
    state.final_hdr = None;
    // The attempt will rewrite view uniforms and lighting bindings. A retained
    // display source from an earlier scene can no longer be composited safely.
    state.committed_view = None;
    state.committed_report = None;
    if resized {
        state.scene_index = 0;
    }
    let mut effective_view = Cow::Borrowed(view);
    if (state.reset_next || resized) && !view.reset_history {
        effective_view.to_mut().reset_history = true;
    }
    if effective_view.reset_history {
        reset_feature_histories(registry, effective_view.id);
    }
    effective_view
}

/// CPU validation and uploads of the scene meshes: nothing is encoded on failure.
fn prepare_meshes(
    run: &mut StageRun<'_, '_>,
    indirect: Option<&crate::indirect::IndirectScene>,
    visibility: Option<&[MeshVisibility]>,
    resolved: &ResolvedFeatures,
    shadow_culling: bool,
) -> Result<()> {
    run.state.mesh.use_shadow_sources = shadow_culling && visibility.is_some();
    let view = run.view;
    if view.reset_history && indirect.is_some() {
        run.state.mesh.invalidate_material_bindings();
    }
    let prepared = run
        .mesh
        .prepare(
            run.gpu,
            run.layouts,
            &mut run.state.mesh,
            MeshPreparation {
                meshes: run.frame.meshes,
                camera: view.camera_position(),
                reset_history: view.reset_history,
                indirect,
                ambient: view.ambient,
                visibility,
                cull: resolved.is_enabled(names::HIZ_VISIBILITY),
                clip_from_world: view.jittered_clip_from_world(),
                render_size: view.render_size,
                surface: run.ssr.is_some(),
                guides: run.guides,
            },
        )
        .context("preparing scene meshes");
    if prepared.is_err() {
        abort_run(run);
    } else {
        let mesh = &run.state.mesh;
        run.state.shadow_work.prepare(
            run.frame.meshes,
            visibility,
            mesh.use_shadow_sources.then_some(mesh.sources.as_slice()),
            shadow_culling,
        );
    }
    // Only incremental uploads retain the source allocation between frames.
    if !run.mesh.incremental {
        run.state.mesh.sources = Vec::new();
    }
    prepared
}

/// Decide whether the opt-in Hi-Z camera visibility runs this frame, and why
/// not when it was requested.
fn plan_hiz(
    run: &mut StageRun<'_, '_>,
    resolved: &ResolvedFeatures,
    visibility: Option<&[MeshVisibility]>,
) {
    let state = &mut *run.state;
    state.hiz_active = false;
    state.hiz_depth_ready = false;
    state.hiz_report = VisibilityReport::default();
    if !resolved.is_enabled(names::HIZ_VISIBILITY) || visibility.is_none() {
        return;
    }
    let count = state.mesh.candidate_count();
    let fallback = if run.hiz.is_none() {
        Some("the device lacks the Hi-Z or indirect draw capabilities".to_owned())
    } else if state.mesh.occluder_count() == 0 {
        Some("no certified occluder was submitted".to_owned())
    } else if count > MAX_INDIRECT_INSTANCES {
        Some(format!(
            "{count} opaque instances exceed the {MAX_INDIRECT_INSTANCES} query budget"
        ))
    } else if state.mesh.indirect_batch_count() > MAX_INDIRECT_BATCHES {
        Some(format!("more than {MAX_INDIRECT_BATCHES} indirect batches"))
    } else {
        None
    };
    state.hiz_report = VisibilityReport {
        requested: true,
        active: false,
        occluders: state.mesh.occluder_count(),
        candidates: count,
        indirect_batches: state.mesh.indirect_batch_count(),
        fallback,
    };
    if state.hiz_report.fallback.is_some() {
        return;
    }
    let render_size = run.view.render_size;
    let reuse = state
        .hiz_view
        .as_ref()
        .is_some_and(|v| v.size() == render_size && v.capacity() as usize >= count);
    if !reuse {
        state.hiz_view = None;
        if let Some((kernel, _)) = run.hiz {
            match kernel.create_view(run.gpu, render_size, count as u32) {
                Ok(created) => state.hiz_view = Some(created),
                Err(error) => {
                    state.hiz_report.fallback = Some(format!("Hi-Z view: {error:#}"));
                }
            }
        }
    }
    state.hiz_active = state.hiz_view.is_some() && state.hiz_report.fallback.is_none();
}

/// Bind the screen-lighting and decal-material targets and prepare lights, shadows and clusters;
/// returns the uploaded light count.
fn prepare_lighting(
    run: &mut StageRun<'_, '_>,
    targets: &FrameTargets,
    resolved: &ResolvedFeatures,
    atlas: ShadowAtlasConfig,
) -> Result<u32> {
    let state = &mut *run.state;
    state.lighting.set_screen(
        &run.gpu.device,
        run.layouts,
        run.lighting,
        targets
            .screen_lighting
            .as_ref()
            .filter(|_| run.needs.screen_lighting),
    );
    state.lighting.set_sky(
        run.gpu,
        run.layouts,
        run.lighting,
        crate::lighting::SkyInputs {
            atmosphere: crate::atmosphere::SURFACE_INPUTS
                .iter()
                .any(|(_, input)| resolved.is_enabled(input)),
            cloud_shadows: resolved.is_enabled(crate::clouds::CLOUD_SHADOWS_FEATURE),
        },
    );
    state.lighting.set_decals(
        &run.gpu.device,
        run.layouts,
        run.lighting,
        targets.decal_material.as_ref().map(|decals| &decals.view),
    );
    state.lighting.begin_fog(run.gpu, run.layouts, run.lighting);
    state
        .lighting
        .prepare(
            run.gpu,
            run.layouts,
            run.lighting,
            &LightingFrame {
                view: run.view,
                lights: run.frame.lights,
                shadows: resolved.is_enabled(names::SHADOWS),
                clusters: resolved.is_enabled(names::CLUSTERS),
                atlas,
            },
        )
        .context("preparing lights")
}

/// Upload the view uniform; returns the unjittered clip-from-world matrix the
/// history commits once the scene succeeds.
fn write_view_uniform(run: &mut StageRun<'_, '_>, light_count: u32) -> Mat4 {
    let view = run.view;
    let state = &mut *run.state;
    let current = view.clip_from_world();
    let previous = state.history.previous(current, view.reset_history);
    let uniform = view.uniform(previous, state.history.frame_index(), light_count);
    run.gpu
        .queue
        .write_buffer(&state.uniform, 0, bytemuck::bytes_of(&uniform));
    current
}

/// Encode and submit the scene stages, then ask the host whether it upscales.
/// `encoder` is replaced by a fresh one for the output stages.
fn run_scene_stages(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    record: &mut FrameRecord,
    host: &mut dyn HostStages,
) -> Result<HostUpscale> {
    for stage in SCENE_STAGES {
        run_stage(run, stage, encoder, record)?;
    }
    let gpu = run.gpu;
    let finished = std::mem::replace(
        encoder,
        gpu.device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine output stages"),
            }),
    );
    gpu.queue.submit([finished.finish()]);
    run.state.shadow_work.submitted();
    run.state.lighting.after_submit();
    #[allow(clippy::expect_used)] // Invariant: the targets stay in the record until retained.
    let targets = record.io.targets.as_ref().expect("targets set above");
    let view = run.view;
    let textures = SceneTextures {
        hdr: targets.scene_color(record.io.scene_index),
        depth: &targets.depth,
        motion: targets.motion.as_ref(),
        reset_history: view.reset_history,
        render_size: view.render_size,
        output_size: view.output_size,
    };
    Ok(host.upscale(gpu, &textures)?)
}

/// Point the output stages at the scene colour, or at the host's upscaled
/// image, which replaces the built-in upscale.
fn apply_upscale_decision(record: &mut FrameRecord, decision: HostUpscale) {
    let io = &mut record.io;
    #[allow(clippy::expect_used)] // Invariant: the targets stay in the record until retained.
    let targets = io.targets.as_ref().expect("targets");
    io.current_hdr = Some(targets.scene_color(io.scene_index).view.clone());
    if let HostUpscale::Upscaled(upscaled) = decision {
        io.current_hdr = Some(upscaled);
        io.source = HdrSource::Host;
        for state in record
            .resolved
            .states
            .iter_mut()
            .filter(|s| s.stage == Stage::Upscale && s.enabled)
        {
            state.activity = Activity::ReplacedByHost;
        }
    }
}

/// Encode the upscale (unless the host upscaled), post and tonemap stages.
fn run_output_stages(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    record: &mut FrameRecord,
) -> Result<()> {
    let stages: &[Stage] = if record.io.source == HdrSource::Host {
        &[Stage::PostProcess, Stage::Tonemap]
    } else {
        &[Stage::Upscale, Stage::PostProcess, Stage::Tonemap]
    };
    for &stage in stages {
        run_stage(run, stage, encoder, record)?;
    }
    Ok(())
}

/// Submit the output stages and commit the scene: history, mesh state,
/// committed view and report, and each scene feature's finished evaluation.
fn commit_scene(
    run: &mut StageRun<'_, '_>,
    encoder: wgpu::CommandEncoder,
    record: &mut FrameRecord,
    evaluation_id: u64,
    current: Mat4,
) {
    let view = run.view;
    let state = &mut *run.state;
    run.gpu.queue.submit([encoder.finish()]);
    state.history.commit(current);
    state.mesh.commit_scene();
    state.committed_evaluation_id = Some(evaluation_id);
    // One full copy per committed frame (decals and overrides included): late
    // presentation and `committed_scene_reset` read it after the frame ends.
    state.committed_view = Some(view.clone());
    state.scene_readable = true;
    state.reset_next = false;
    state.report = ViewReport {
        view: Some(view.id),
        evaluation_id: Some(evaluation_id),
        draws: state.mesh.draws,
        draw_calls: record.stats.draw_calls,
        instances: record.stats.instances,
        features: record.resolved.clone(),
        lighting: state.lighting.report.clone(),
        aborted: false,
        visibility: state.hiz_report.clone(),
    };
    let mut scene_report = state.report.clone();
    for feature in &mut scene_report.features.states {
        if !matches!(feature.stage, Stage::Overlay | Stage::Composite)
            && feature.activity == Activity::Pending
        {
            feature.activity = Activity::Ran;
        }
    }
    state.committed_report = Some(scene_report);
    for feature in &record.resolved.states {
        if feature.runs()
            && !matches!(feature.stage, Stage::Overlay | Stage::Composite)
            && let FeatureBody::Owned(owned) = &mut run.registry.features[feature.index].body
        {
            owned.finish_scene(view.id, evaluation_id);
        }
    }
}

/// Encode and submit the late presentation (overlays and composites over the
/// UI-free display source), or mark its features idle when the view has none.
fn late_presentation(
    run: &mut StageRun<'_, '_>,
    composite_copy: &mut OutputPass,
    record: &mut FrameRecord,
    target: &OutputTarget,
    host: &mut dyn HostStages,
) -> Result<()> {
    let mut encoder = run
        .gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine late presentation"),
        });
    let result = if run.view.presentation == Presentation::Enabled {
        encode_late_presentation(run, composite_copy, &mut encoder, record, target, host)
    } else {
        for feature in record
            .resolved
            .states
            .iter_mut()
            .filter(|f| matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
        {
            feature.activity = Activity::Idle;
        }
        Ok(())
    };
    if result.is_ok() {
        run.gpu.queue.submit([encoder.finish()]);
    }
    result
}

/// Copy the UI-free display source into the composite targets, run the
/// overlay and composite stages and copy the result to the final output.
fn encode_late_presentation(
    run: &mut StageRun<'_, '_>,
    composite_copy: &mut OutputPass,
    encoder: &mut wgpu::CommandEncoder,
    record: &mut FrameRecord,
    target: &OutputTarget,
    host: &mut dyn HostStages,
) -> Result<()> {
    let gpu = run.gpu;
    let view = run.view;
    let io = &mut record.io;
    let base = run
        .state
        .display_base
        .as_ref()
        .context("no retained display source")?;
    let composite = io.composite.as_ref().context("no presentation targets")?;
    composite_copy.encode_with(
        &gpu.device,
        &gpu.queue,
        encoder,
        OutputJob {
            hdr: &base.view,
            target: &composite.colors[0].view,
            format: target.format,
            viewport: Viewport::full(target.size),
            linear: view.linear_output,
        },
    )?;
    io.output.as_mut().context("no output")?.view = composite.colors[0].view.clone();
    io.composite_index = 0;
    let mut frame = PresentationFrame {
        gpu,
        layouts: run.layouts,
        registry: &mut *run.registry,
        view_bind_group: run.state.lighting.bind_group(),
        view,
        world: run.frame.world,
        encoder: &mut *encoder,
        io: &mut *io,
        resolved: &mut record.resolved,
        stats: &mut record.stats,
        host,
    };
    for stage in [Stage::Overlay, Stage::Composite] {
        run_presentation(stage, &mut frame)?;
    }
    finish_presentation(composite_copy, gpu, encoder, io, view.linear_output)
}

/// Return the targets to the view state and keep the frame's final HDR
/// texture for readback.
fn retain_outputs(run: &mut StageRun<'_, '_>, record: &mut FrameRecord) {
    let io = &mut record.io;
    let state = &mut *run.state;
    #[allow(clippy::expect_used)] // Invariant: the targets stay in the record until retained.
    let targets = io.targets.take().expect("targets set above");
    state.final_hdr = match io.source {
        HdrSource::Scene => Some(targets.scene_color(io.scene_index).texture.clone()),
        HdrSource::Upscaled => targets.upscaled.as_ref().map(|t| t.texture.clone()),
        HdrSource::Post(i) => targets.post[i].as_ref().map(|t| t.texture.clone()),
        HdrSource::Host => None,
    };
    state.targets = Some(targets);
    state.scene_index = io.scene_index;
    state.composite = io.composite.take();
}

/// The report of a fully presented frame, also kept as the view's last report.
fn final_report(run: &mut StageRun<'_, '_>, record: FrameRecord, evaluation_id: u64) -> ViewReport {
    let FrameRecord {
        mut resolved,
        stats,
        ..
    } = record;
    for feature in &mut resolved.states {
        if feature.activity == Activity::Pending {
            feature.activity = Activity::Ran;
        }
    }
    let state = &mut *run.state;
    let report = ViewReport {
        view: Some(run.view.id),
        evaluation_id: Some(evaluation_id),
        draws: state.mesh.draws,
        draw_calls: stats.draw_calls,
        instances: stats.instances,
        features: resolved,
        lighting: state.lighting.report.clone(),
        aborted: false,
        visibility: state.hiz_report.clone(),
    };
    state.report = report.clone();
    report
}

/// The report of a frame the host aborted in its upscale hook, after the
/// attempt is abandoned.
fn aborted_report(
    run: &mut StageRun<'_, '_>,
    mut record: FrameRecord,
    evaluation_id: u64,
) -> ViewReport {
    abort_record(run, &mut record);
    let report = ViewReport {
        view: Some(run.view.id),
        evaluation_id: Some(evaluation_id),
        aborted: true,
        features: record.resolved,
        lighting: run.state.lighting.report.clone(),
        ..Default::default()
    };
    run.state.report = report.clone();
    report
}

/// Abandon the attempt and return its targets to the view state.
fn abort_record(run: &mut StageRun<'_, '_>, record: &mut FrameRecord) {
    abort_run(run);
    run.state.targets = record.io.targets.take();
    run.state.composite = record.io.composite.take();
}

/// Abandon the attempt: the next frame resets every history.
fn abort_run(run: &mut StageRun<'_, '_>) {
    abort_scene(run.state, run.registry, run.view.id);
}

fn reset_feature_histories(registry: &mut FeatureRegistry, view: ViewId) {
    for entry in &mut registry.features {
        if let FeatureBody::Owned(feature) = &mut entry.body {
            feature.reset_history(view);
        }
    }
}

fn abort_scene(state: &mut ViewState, registry: &mut FeatureRegistry, view: ViewId) {
    state.mesh.abort_scene();
    state.reset_next = true;
    reset_feature_histories(registry, view);
}
