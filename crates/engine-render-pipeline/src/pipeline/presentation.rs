//! Late presentation: overlays, composite filters and pinned sequences.

use super::{HostStages, OVERLAY_ONLY, ScenePipeline, ViewReport, ViewState};
use crate::builtin::passes::{OutputJob, OutputPass};
use crate::context::{FrameIo, OutputTarget, PresentationInput};
use crate::error::{Context, Error, Result, ensure};
use crate::feature::{Activity, FeatureBody, FeatureRegistry, ResolvedFeatures, Stage};
use crate::instancing::DrawStats;
use crate::overlay::{PresentationFrame, run_presentation};
use crate::targets::CompositeTargets;
use crate::view::{Presentation, ViewData, ViewId, Viewport};
use bevy_ecs::world::World;
use engine_render_wgpu::GpuContext;

/// One presentation without a 3D scene: overlays and final filters into
/// `target`, optionally over an already tonemapped `source`.
struct OverlayPresentation<'a> {
    source: Option<PresentationInput<'a>>,
    target: &'a OutputTarget,
    world: Option<&'a World>,
    overrides: &'a crate::FeatureOverrides,
    /// Keep display-linear values above 1.0 in the presentation copies.
    linear: bool,
}

impl ScenePipeline {
    /// Retry only the late presentation of the last committed scene.
    /// Scene features, camera/model history, and host upscale are untouched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] without a committed scene, [`Error::Invalid`] if the
    /// scene has no late presentation or the target size or format differs, and the
    /// failures of the presentation features and host hooks.
    pub fn retry_view_presentation(
        &mut self,
        view_id: ViewId,
        target: &OutputTarget,
        world: Option<&World>,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        let state = self
            .views
            .get_mut(&view_id)
            .context("no committed scene for view")?;
        let view = state
            .committed_view
            .as_ref()
            .context("no committed scene for view")?;
        ensure!(
            view.presentation == Presentation::Enabled,
            "scene has no late presentation"
        );
        let base = state
            .display_base
            .as_ref()
            .context("no retained display source")?;
        ensure!(
            base.size() == target.size && base.texture.format() == target.format,
            "retry target size/format differs from committed scene"
        );
        let mut resolved = self.registry.resolve(&view.features);
        for feature in resolved
            .states
            .iter_mut()
            .filter(|f| !matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
        {
            feature.activity = Activity::Idle;
        }
        let mut io = presentation_io(&self.gpu.device, target, state.composite.take(), true);
        let mut stats = DrawStats::default();
        let mut encoder = self
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine retry presentation"),
            });
        let result = (|| -> Result<()> {
            let composite = io.composite.as_ref().context("no presentation targets")?;
            self.composite_copy.encode_with(
                &self.gpu.device,
                &self.gpu.queue,
                &mut encoder,
                OutputJob {
                    hdr: &base.view,
                    target: &composite.colors[0].view,
                    format: target.format,
                    viewport: Viewport::full(target.size),
                    linear: view.linear_output,
                },
            )?;
            let mut frame = PresentationFrame {
                gpu: &self.gpu,
                layouts: &self.layouts,
                registry: &mut self.registry,
                view_bind_group: state.lighting.bind_group(),
                view,
                world,
                encoder: &mut encoder,
                io: &mut io,
                resolved: &mut resolved,
                stats: &mut stats,
                host,
            };
            for stage in [Stage::Overlay, Stage::Composite] {
                run_presentation(stage, &mut frame)?;
            }
            finish_presentation(
                &mut self.composite_copy,
                &self.gpu,
                &mut encoder,
                &io,
                view.linear_output,
            )
        })();
        if result.is_ok() {
            self.gpu.queue.submit([encoder.finish()]);
        }
        state.composite = io.composite.take();
        result?;
        let mut report = state
            .committed_report
            .clone()
            .context("no committed scene report")?;
        merge_retried(&mut report, resolved, &stats);
        state.report = report.clone();
        Ok(report)
    }

    /// Run overlays and final display filters without a 3D scene.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a zero-sized target, and the failures of the
    /// presentation features and host hooks.
    pub fn render_overlay_only(
        &mut self,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_presentation(
            OverlayPresentation {
                source: None,
                target,
                world,
                overrides,
                linear: false,
            },
            host,
        )
    }

    /// [`Self::render_overlay_only`] into a display-linear HDR image: the
    /// presentation copies keep values above 1.0 (see
    /// `ViewData::linear_output`).
    ///
    /// # Errors
    ///
    /// See [`Self::render_overlay_only`].
    pub fn render_overlay_only_linear(
        &mut self,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        self.render_presentation(
            OverlayPresentation {
                source: None,
                target,
                world,
                overrides,
                linear: true,
            },
            host,
        )
    }

    /// Composite overlays and final filters over an already tonemapped,
    /// UI-free image. A floating-point HDR target preserves display-linear
    /// highlights. Source and target have equal size. The source may alias
    /// the target: it is sampled into an owned scratch image before any writes
    /// to the caller's target. Scene temporal histories are not advanced.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if the source and target sizes differ or are zero,
    /// and the failures of the presentation features and host hooks.
    pub fn render_overlay_over(
        &mut self,
        source: PresentationInput<'_>,
        target: &OutputTarget,
        world: Option<&World>,
        overrides: &crate::FeatureOverrides,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        ensure!(
            source.size == target.size,
            "presentation source and target sizes must match"
        );
        self.render_presentation(
            OverlayPresentation {
                source: Some(source),
                target,
                world,
                overrides,
                linear: target.format == crate::HDR_FORMAT,
            },
            host,
        )
    }

    fn render_presentation(
        &mut self,
        request: OverlayPresentation<'_>,
        host: &mut dyn HostStages,
    ) -> Result<ViewReport> {
        let OverlayPresentation {
            source,
            target,
            world,
            overrides,
            linear,
        } = request;
        ensure!(
            target.size[0] > 0 && target.size[1] > 0,
            "presentation target must be nonzero"
        );
        let size = target.size;
        let mut view = ViewData::new(
            OVERLAY_ONLY,
            glam::Mat4::IDENTITY,
            glam::Mat4::IDENTITY,
            size,
            size,
        )?;
        view.features = overrides.clone();
        view.linear_output = linear;
        let device = self.gpu.device.clone();
        let gpu = &self.gpu;
        let layouts = &self.layouts;
        let state = self
            .views
            .entry(OVERLAY_ONLY)
            .or_insert_with(|| ViewState::new(gpu, layouts, &self.lighting));
        let uniform = view.uniform(view.clip_from_world(), 0, 0);
        gpu.queue
            .write_buffer(&state.uniform, 0, bytemuck::bytes_of(&uniform));
        let mut resolved = self.registry.resolve(&view.features);
        for feature in resolved
            .states
            .iter_mut()
            .filter(|f| !matches!(f.stage, Stage::Overlay | Stage::Composite) && f.enabled)
        {
            feature.activity = Activity::Idle;
        }
        let needs_composite =
            source.is_some() || composite_needed(&self.registry, &resolved, &view);
        let mut io = presentation_io(&device, target, state.composite.take(), needs_composite);
        let mut stats = DrawStats::default();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("engine late presentation"),
        });
        let result = (|| -> Result<()> {
            begin_presentation(
                &mut self.composite_copy,
                gpu,
                &mut encoder,
                &io,
                source,
                linear,
            )?;
            let mut frame = PresentationFrame {
                gpu,
                layouts,
                registry: &mut self.registry,
                view_bind_group: state.lighting.bind_group(),
                view: &view,
                world,
                encoder: &mut encoder,
                io: &mut io,
                resolved: &mut resolved,
                stats: &mut stats,
                host,
            };
            for stage in [Stage::Overlay, Stage::Composite] {
                run_presentation(stage, &mut frame)?;
            }
            finish_presentation(&mut self.composite_copy, gpu, &mut encoder, &io, linear)
        })();
        gpu.queue.submit([encoder.finish()]);
        state.composite = io.composite.take();
        result?;
        for feature in &mut resolved.states {
            if feature.activity == Activity::Pending {
                feature.activity = Activity::Ran;
            }
        }
        let report = ViewReport {
            view: None,
            draw_calls: stats.draw_calls,
            instances: stats.instances,
            features: resolved,
            ..Default::default()
        };
        state.report = report.clone();
        Ok(report)
    }

    /// Pin presentation data before producing a UI-free scene or generated
    /// frames. Only effective enabled participants acquire snapshots, in their
    /// execution order. The host must end the sequence on every Result path.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if a sequence is already active, or the failure of a
    /// feature pinning its data, after releasing what was pinned.
    pub fn begin_presentation_sequence(
        &mut self,
        overrides: &crate::FeatureOverrides,
    ) -> Result<()> {
        ensure!(
            !self.presentation_sequence,
            "presentation sequence already active"
        );
        let resolved = self.registry.resolve(overrides);
        self.presentation_sequence = true;
        self.presentation_sequence_features.clear();
        let result = (|| {
            for state in resolved.states.iter().filter(|state| state.runs()) {
                let index = state.index;
                let entry = &mut self.registry.features[index];
                if matches!(entry.descriptor.stage, Stage::Overlay | Stage::Composite)
                    && let FeatureBody::Owned(feature) = &mut entry.body
                {
                    // Include the attempted feature so an error can release its
                    // partially acquired snapshot; never end an unstarted one.
                    self.presentation_sequence_features.push(index);
                    feature.begin_presentation_sequence()?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            self.end_presentation_sequence();
        }
        result
    }

    /// Release every participant of the active sequence; no-op without one.
    pub fn end_presentation_sequence(&mut self) {
        if !self.presentation_sequence {
            return;
        }
        for index in std::mem::take(&mut self.presentation_sequence_features)
            .into_iter()
            .rev()
        {
            if let FeatureBody::Owned(feature) = &mut self.registry.features[index].body {
                feature.end_presentation_sequence();
            }
        }
        self.presentation_sequence = false;
    }

    /// Share a snapshot across all outputs, or join the host's existing
    /// sequence. Releases a locally created sequence on success and error.
    /// `body` may fail with any error type that a pipeline [`Error`] converts into.
    ///
    /// # Errors
    ///
    /// Returns the failure to begin the sequence (see
    /// [`Self::begin_presentation_sequence`]) or the error of `body`.
    pub fn with_presentation_sequence<T, E: From<Error>>(
        &mut self,
        overrides: &crate::FeatureOverrides,
        body: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        if self.presentation_sequence {
            return body(self);
        }
        self.begin_presentation_sequence(overrides)?;
        let result = body(self);
        self.end_presentation_sequence();
        result
    }

    /// Names of running presentation extensions that have not opted into
    /// replay on generated frames. Disabled features do not block generation.
    pub fn presentation_blockers(&self, overrides: &crate::FeatureOverrides) -> Vec<String> {
        self.registry.presentation_blockers(overrides)
    }
}

/// Fold a retried late presentation into the committed scene report: the
/// overlay and composite feature states and the extra draws.
fn merge_retried(report: &mut ViewReport, mut resolved: ResolvedFeatures, stats: &DrawStats) {
    for feature in &mut resolved.states {
        if feature.activity == Activity::Pending {
            feature.activity = Activity::Ran;
        }
    }
    for retry_state in resolved
        .states
        .into_iter()
        .filter(|feature| matches!(feature.stage, Stage::Overlay | Stage::Composite))
    {
        if let Some(state) = report
            .features
            .states
            .iter_mut()
            .find(|state| state.name == retry_state.name)
        {
            *state = retry_state;
        }
    }
    report.draw_calls += stats.draw_calls;
    report.instances += stats.instances;
}

fn composite_needed(
    registry: &FeatureRegistry,
    resolved: &ResolvedFeatures,
    view: &ViewData,
) -> bool {
    registry.features.iter().any(|entry| {
        entry.descriptor.stage == Stage::Composite
            && resolved.is_enabled(&entry.descriptor.name)
            && match &entry.body {
                FeatureBody::Owned(feature) => feature.composite_active(view),
                _ => false,
            }
    })
}

pub(super) fn presentation_io(
    device: &wgpu::Device,
    target: &OutputTarget,
    cached: Option<CompositeTargets>,
    active: bool,
) -> FrameIo {
    let mut io = FrameIo {
        output: Some(target.clone()),
        composite: cached,
        ..Default::default()
    };
    if active {
        let targets = match io.composite.take() {
            Some(targets) if targets.size == target.size && targets.format == target.format => {
                targets
            }
            _ => CompositeTargets::new(device, target.size, target.format),
        };
        #[allow(clippy::expect_used)] // Invariant: `output` is set to `Some` above.
        let output = io.output.as_mut().expect("set above");
        output.view = targets.colors[0].view.clone();
        io.final_output = Some(target.clone());
        io.composite = Some(targets);
    }
    io
}

/// Seed the presentation output: copy the source scene into it, or clear it
/// when an intermediate output exists without a source.
fn begin_presentation(
    copy: &mut OutputPass,
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    io: &FrameIo,
    source: Option<PresentationInput<'_>>,
    linear: bool,
) -> Result<()> {
    if let Some(source) = source {
        let output = io.output.as_ref().context("no presentation output")?;
        copy.encode_with(
            &gpu.device,
            &gpu.queue,
            encoder,
            OutputJob {
                hdr: source.view,
                target: &output.view,
                format: output.format,
                viewport: Viewport::full(output.size),
                linear,
            },
        )?;
    } else if io.final_output.is_some() {
        let output = io.output.as_ref().context("no presentation output")?;
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("engine clear presentation"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    Ok(())
}

pub(super) fn finish_presentation(
    copy: &mut OutputPass,
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    io: &FrameIo,
    linear: bool,
) -> Result<()> {
    if let Some(target) = &io.final_output {
        let source = &io.output.as_ref().context("no composite source")?.view;
        copy.encode_with(
            &gpu.device,
            &gpu.queue,
            encoder,
            OutputJob {
                hdr: source,
                target: &target.view,
                format: target.format,
                viewport: Viewport::full(target.size),
                linear,
            },
        )?;
    }
    Ok(())
}
