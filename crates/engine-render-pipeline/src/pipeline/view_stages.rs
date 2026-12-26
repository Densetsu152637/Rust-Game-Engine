//! Scene and output stage execution of one view: feature dispatch and the
//! built-in passes.

use super::{SceneFrame, ViewState, names};
use crate::builtin::mesh::MeshRenderer;
use crate::builtin::passes::{OutputJob, OutputPass, UpscalePass};
use crate::builtin::ssr::{SsrJob, SsrPass};
use crate::context::{FeatureContext, FrameIo, HdrSource, PipelineLayouts};
use crate::error::{Context, Error, Result, bail, ensure};
use crate::feature::{
    Activity, FeatureBody, FeatureNeeds, FeatureRegistry, ResolvedFeatures, Stage,
};
use crate::instancing::DrawStats;
use crate::lighting::LightingRenderer;
use crate::shader::SurfaceOutput;
use crate::ssr::SsrSettings;
use crate::targets::Target;
use crate::view::ViewData;
use crate::visibility::HiZIndirect;
use engine_render_hiz::HiZKernel;
use engine_render_wgpu::GpuContext;

/// The pipeline parts, view state and per-view inputs a stage reads and writes.
pub(super) struct StageRun<'a, 'f> {
    pub(super) gpu: &'a GpuContext,
    pub(super) layouts: &'a PipelineLayouts,
    pub(super) registry: &'a mut FeatureRegistry,
    pub(super) mesh: &'a mut MeshRenderer,
    pub(super) hiz: Option<&'a (HiZKernel, HiZIndirect)>,
    pub(super) output: &'a mut OutputPass,
    pub(super) upscale: &'a UpscalePass,
    pub(super) ssr_pass: &'a SsrPass,
    pub(super) shadow_alignment: u32,
    pub(super) lighting: &'a LightingRenderer,
    pub(super) state: &'a mut ViewState,
    pub(super) view: &'a ViewData,
    pub(super) frame: &'a SceneFrame<'f>,
    pub(super) needs: FeatureNeeds,
    /// Screen-space reflection settings while `engine.ssr` is active in the view.
    pub(super) ssr: Option<SsrSettings>,
    /// Whether `engine.decals.material` runs in the view.
    pub(super) decal_material: bool,
    pub(super) guides: bool,
}

/// What one view's frame records across its stages: targets and outputs,
/// feature activity and draw counts.
pub(super) struct FrameRecord {
    pub(super) io: FrameIo,
    pub(super) resolved: ResolvedFeatures,
    pub(super) stats: DrawStats,
}

/// Run every enabled feature of `stage` in registry order.
pub(super) fn run_stage(
    run: &mut StageRun<'_, '_>,
    stage: Stage,
    encoder: &mut wgpu::CommandEncoder,
    record: &mut FrameRecord,
) -> Result<()> {
    let FrameRecord {
        io,
        resolved,
        stats,
    } = record;
    if stage == Stage::Shadow {
        run.state
            .shadow_work
            .begin(&run.state.lighting, resolved, encoder);
    }
    // The resolved states are in registry order and carry the registry index.
    for state in resolved.states.iter_mut().filter(|s| s.stage == stage) {
        if !state.runs() {
            continue;
        }
        let name = state.name.as_str();
        let builtin = matches!(
            run.registry.features[state.index].body,
            FeatureBody::Builtin
        );
        if builtin {
            let ran = run_builtin(run, name, encoder, io, stats)
                .with_context(|| format!("render feature {name}"))?;
            if !ran {
                state.activity = Activity::Idle;
            }
            continue;
        }
        let registered = &mut run.registry.features[state.index];
        match &mut registered.body {
            FeatureBody::Builtin | FeatureBody::Host | FeatureBody::Descriptor => {}
            FeatureBody::Owned(feature) => {
                ensure!(
                    registered.prepared,
                    "render feature {name} was not prepared"
                );
                let mut context = FeatureContext {
                    gpu: run.gpu,
                    encoder,
                    stage,
                    view: run.view,
                    view_bind_group: if stage == Stage::Shadow {
                        run.state.lighting.shadow_group()
                    } else {
                        run.state.lighting.bind_group()
                    },
                    layouts: run.layouts,
                    world: run.frame.world,
                    shadows: Some(&run.state.lighting),
                    io,
                    stats,
                    name,
                };
                feature
                    .encode(&mut context)
                    .with_context(|| format!("render feature {name}"))?;
                if let Some(fog) = io.fog.take() {
                    run.state
                        .lighting
                        .publish_fog(run.gpu, run.layouts, run.lighting, fog);
                }
            }
        }
    }
    if stage == Stage::Shadow {
        run.state.shadow_work.finish(encoder);
    }
    Ok(())
}

/// Draw only certified current-frame occluders into the isolated depth target.
fn run_hiz_depth(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    if !run.state.hiz_active {
        return Ok(false);
    }
    let targets = io.targets.as_mut().context("no scene targets")?;
    let depth = targets.ensure_occluder_depth(&run.gpu.device);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(names::HIZ_DEPTH),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth.view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    run.mesh
        .draw_occluder_depth(&mut pass, run.state.lighting.bind_group(), &run.state.mesh);
    drop(pass);
    run.state.hiz_depth_ready = true;
    Ok(true)
}

/// Query the pyramid of the isolated depth and compact the opaque instances.
/// Any failure leaves the unchanged direct opaque path and says why.
fn run_hiz_visibility(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    if !run.state.hiz_active {
        return Ok(false);
    }
    let outcome = (|| -> Result<()> {
        ensure!(
            run.state.hiz_depth_ready,
            "engine.hiz.depth is disabled, so no certified depth exists"
        );
        let (kernel, adapter) = run.hiz.context("Hi-Z capabilities unavailable")?;
        let view = run.state.hiz_view.as_ref().context("Hi-Z view missing")?;
        let targets = io.targets.as_ref().context("no scene targets")?;
        let depth = targets
            .occluder_depth
            .as_ref()
            .context("occluder depth missing")?;
        let size = view.size();
        let masks = kernel
            .encode(
                run.gpu,
                encoder,
                view,
                &depth.texture,
                [0, 0, size[0], size[1]],
                run.state.mesh.queries(),
            )
            .map_err(Error::external)?;
        run.mesh.encode_visibility(
            run.gpu,
            encoder,
            adapter,
            &masks,
            &mut run.state.mesh,
            run.layouts,
        )
    })();
    match outcome {
        Ok(()) => {
            run.state.hiz_report.active = true;
            Ok(true)
        }
        Err(error) => {
            run.state.hiz_active = false;
            run.state.hiz_report.fallback = Some(format!("{error:#}"));
            Ok(false)
        }
    }
}

/// Depth-test the lit material against the normal prepass for reconstruction
/// or the final opaque depth for screen-space reflections.
fn run_surface_material(
    output: SurfaceOutput,
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    let targets = io.targets.as_ref().context("no scene targets")?;
    let (name, colors) = match output {
        SurfaceOutput::Specular => {
            if run.ssr.is_none() {
                return Ok(false);
            }
            let surface = targets
                .surface_material
                .as_ref()
                .context("surface-material targets")?;
            (names::SURFACE_MATERIAL, surface.targets())
        }
        SurfaceOutput::Diffuse => {
            let Some(guides) = &targets.rt_guides else {
                return Ok(false);
            };
            (names::RT_GUIDES, guides.each_ref())
        }
    };
    fn clear(target: &Target) -> Option<wgpu::RenderPassColorAttachment<'_>> {
        Some(wgpu::RenderPassColorAttachment {
            view: &target.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })
    }
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(name),
        color_attachments: &colors.map(clear),
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth.view,
            // Read-only: the scene depth is only tested against.
            depth_ops: None,
            stencil_ops: None,
        }),
        ..Default::default()
    });
    *stats += run.mesh.draw_surface_material(
        output,
        &mut pass,
        run.state.lighting.bind_group(),
        &run.state.mesh,
    )?;
    Ok(true)
}

/// Trace and composite screen-space reflections into a distinct scene colour.
fn run_ssr(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    let Some(settings) = run.ssr else {
        return Ok(false);
    };
    let device = &run.gpu.device;
    let (source, destination) = io.swap_scene(device)?;
    let targets = io.targets.as_ref().context("no scene targets")?;
    let surface = targets
        .surface_material
        .as_ref()
        .context("surface-material targets")?;
    run.ssr_pass.encode(
        device,
        &run.gpu.queue,
        encoder,
        SsrJob {
            view: run.view,
            view_group: run.state.lighting.bind_group(),
            settings: &settings,
            source: &source,
            depth: &targets.depth.view,
            surface,
            destination: &destination,
        },
    );
    Ok(true)
}

/// Built-in work; `Ok(false)` when there was nothing to do.
fn run_builtin(
    run: &mut StageRun<'_, '_>,
    name: &str,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    match name {
        names::HIZ_DEPTH => return run_hiz_depth(run, encoder, io),
        names::HIZ_VISIBILITY => return run_hiz_visibility(run, encoder, io),
        names::SURFACE_MATERIAL => {
            return run_surface_material(SurfaceOutput::Specular, run, encoder, io, stats);
        }
        names::RT_GUIDES => {
            return run_surface_material(SurfaceOutput::Diffuse, run, encoder, io, stats);
        }
        names::SSR => return run_ssr(run, encoder, io),
        _ => {}
    }
    if name == names::CLUSTERS {
        if !run.state.lighting.dispatch {
            return Ok(false);
        }
        run.lighting
            .encode_clusters(encoder, &mut run.state.lighting);
        return Ok(true);
    }
    // Every remaining built-in requires the scene targets, even those that
    // do not draw into them.
    io.targets.as_mut().context("no scene targets")?;
    match name {
        names::SHADOWS => Ok(run_shadows(run, encoder, stats)),
        names::NORMALS | names::MOTION => run_prepass(run, name, encoder, io, stats),
        names::OPAQUE | names::TRANSPARENT => run_scene_pass(run, name, encoder, io, stats),
        names::UPSCALE => run_upscale(run, encoder, io),
        names::OUTPUT => run_output(run, encoder, io),
        other => bail!("unknown built-in feature {other}"),
    }
}

/// Shadow casters into the pages of the view's shadow atlas.
fn run_shadows(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    stats: &mut DrawStats,
) -> bool {
    let state = &mut *run.state;
    if state.shadow_work.reused() {
        return true;
    }
    let draws = &state.lighting.draws;
    if draws.is_empty() {
        return false;
    }
    let atlas = state.lighting.atlas();
    for (layer, target) in atlas.layer_views.iter().enumerate() {
        if !draws.iter().any(|d| d.layer == layer as u32) {
            continue;
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("engine shadow atlas page"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: target,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        for draw in draws.iter().filter(|d| d.layer == layer as u32) {
            let size = draw.size as f32;
            pass.set_viewport(draw.x as f32, draw.y as f32, size, size, 0.0, 1.0);
            pass.set_scissor_rect(draw.x, draw.y, draw.size, draw.size);
            let work = &state.shadow_work;
            let tile = run.mesh.draw_shadow(
                &mut pass,
                state.lighting.shadow_group(),
                &state.mesh,
                draw.index * run.shadow_alignment,
                work.selection(draw.view.clip_from_world),
            );
            state.shadow_work.record(draw.index, tile);
            *stats += tile;
        }
    }
    true
}

/// World normals or motion vectors, when a feature or the host needs them.
fn run_prepass(
    run: &StageRun<'_, '_>,
    name: &str,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    let normals = name == names::NORMALS;
    if (normals && !run.needs.normals) || (!normals && !run.needs.motion) {
        return Ok(false);
    }
    let targets = io.targets.as_mut().context("no scene targets")?;
    let (color, depth, depth_load) = if normals {
        let target = targets.normals.as_ref().context("normals target")?;
        (&target.view, &targets.depth.view, wgpu::LoadOp::Load)
    } else {
        let target = targets.motion.as_ref().context("motion target")?;
        let depth = targets.motion_depth.as_ref().context("motion depth")?;
        (&target.view, &depth.view, wgpu::LoadOp::Clear(1.0))
    };
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(name),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: depth_load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    let state = &*run.state;
    *stats += run
        .mesh
        .draw_prepass(&mut pass, state.lighting.bind_group(), &state.mesh, normals);
    Ok(true)
}

/// Opaque or transparent engine meshes into the current scene colour.
fn run_scene_pass(
    run: &StageRun<'_, '_>,
    name: &str,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
    stats: &mut DrawStats,
) -> Result<bool> {
    let scene_index = io.scene_index;
    let targets = io.targets.as_mut().context("no scene targets")?;
    let state = &*run.state;
    let view_group = state.lighting.bind_group();
    let opaque = name == names::OPAQUE;
    let label = if opaque {
        "engine opaque"
    } else {
        "engine transparent"
    };
    let mut pass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &targets.scene_color(scene_index).view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
        .forget_lifetime();
    if opaque {
        *stats += run.mesh.draw_opaque(&mut pass, view_group, &state.mesh)?;
    } else {
        *stats += run
            .mesh
            .draw_transparent(&mut pass, view_group, &state.mesh);
    }
    Ok(true)
}

/// The built-in upscale of the render-size scene colour to the output size.
fn run_upscale(
    run: &StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    let device = &run.gpu.device;
    let targets = io.targets.as_mut().context("no scene targets")?;
    if targets.render_size == targets.output_size {
        io.current_hdr = Some(targets.scene_color(io.scene_index).view.clone());
        io.source = HdrSource::Scene;
        return Ok(false);
    }
    let source = targets.scene_color(io.scene_index).view.clone();
    let destination = targets.ensure_upscaled(device).view.clone();
    run.upscale.encode(
        device,
        &run.gpu.queue,
        encoder,
        &source,
        &destination,
        run.view.output_size,
    );
    io.current_hdr = Some(destination);
    io.source = HdrSource::Upscaled;
    Ok(true)
}

/// The output operator from the current HDR colour into the output target.
fn run_output(
    run: &mut StageRun<'_, '_>,
    encoder: &mut wgpu::CommandEncoder,
    io: &mut FrameIo,
) -> Result<bool> {
    let hdr = io.current_hdr.clone().context("no HDR colour to output")?;
    let target = io.output.as_ref().context("no output target")?;
    run.output.encode_with(
        &run.gpu.device,
        &run.gpu.queue,
        encoder,
        OutputJob {
            hdr: &hdr,
            target: &target.view,
            format: target.format,
            viewport: target.viewport,
            linear: run.view.linear_output,
        },
    )?;
    Ok(true)
}
