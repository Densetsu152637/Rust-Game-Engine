//! Render-size scene targets and the outputs of one view's frame.

use super::presentation_io;
use super::view_stages::{FrameRecord, StageRun};
use crate::context::OutputTarget;
use crate::feature::ResolvedFeatures;
use crate::instancing::DrawStats;
use crate::targets::{FrameTargets, Target};
use crate::view::Presentation;

/// The view's render-size targets, reused while the sizes match, with the
/// optional targets this frame needs.
pub(super) fn scene_targets(run: &mut StageRun<'_, '_>) -> FrameTargets {
    let device = &run.gpu.device;
    let view = run.view;
    let mut targets = match run.state.targets.take() {
        Some(t) if t.render_size == view.render_size && t.output_size == view.output_size => t,
        _ => FrameTargets::new(device, view.render_size, view.output_size),
    };
    if run.state.hiz_active {
        targets.ensure_occluder_depth(device);
    }
    if run.needs.normals {
        targets.ensure_normals(device);
    }
    if run.needs.motion {
        targets.ensure_motion(device);
    }
    if run.needs.screen_lighting {
        targets.ensure_screen_lighting(device);
    }
    if run.guides {
        targets.rt_guides.get_or_insert_with(|| {
            ["RT normal roughness", "RT specular", "RT diffuse"].map(|label| {
                Target::new(
                    device,
                    label,
                    view.render_size,
                    crate::targets::SURFACE_MATERIAL_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                )
            })
        });
    } else {
        targets.rt_guides = None;
    }
    if run.ssr.is_some() {
        targets.ensure_surface_material(device);
    } else {
        // Release the three render-size targets once the view stops using them.
        targets.surface_material = None;
    }
    if run.decal_material {
        targets.ensure_decal_material(device);
    } else {
        targets.decal_material = None;
    }
    targets
}

/// The frame's outputs (the UI-free display source when presentation is
/// enabled), plus the scene encoder with every scene target cleared.
pub(super) fn begin_record(
    run: &mut StageRun<'_, '_>,
    target: &OutputTarget,
    targets: FrameTargets,
    resolved: ResolvedFeatures,
) -> (FrameRecord, wgpu::CommandEncoder) {
    let device = &run.gpu.device;
    let state = &mut *run.state;
    let composite = run.view.presentation == Presentation::Enabled;
    let mut io = presentation_io(device, target, state.composite.take(), composite);
    if composite {
        let base = state.display_base.get_or_insert_with(|| {
            Target::new(
                device,
                "engine UI-free display",
                target.size,
                target.format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        });
        if base.size() != target.size || base.texture.format() != target.format {
            *base = Target::new(
                device,
                "engine UI-free display",
                target.size,
                target.format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
        }
        #[allow(clippy::expect_used)] // Invariant: the output is set.
        let output = io.output.as_mut().expect("output");
        output.view = base.view.clone();
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("engine scene stages"),
    });
    clear_scene(&mut encoder, &targets);
    io.targets = Some(targets);
    let record = FrameRecord {
        io,
        resolved,
        stats: DrawStats::default(),
    };
    (record, encoder)
}

/// Clear the scene colour, optional prepass and screen-lighting targets and
/// the depth.
fn clear_scene(encoder: &mut wgpu::CommandEncoder, targets: &FrameTargets) {
    fn clear(
        view: &wgpu::TextureView,
        color: wgpu::Color,
    ) -> Option<wgpu::RenderPassColorAttachment<'_>> {
        Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(color),
                store: wgpu::StoreOp::Store,
            },
        })
    }
    let mut colors = vec![clear(&targets.hdr.view, wgpu::Color::BLACK)];
    if let Some(normals) = &targets.normals {
        colors.push(clear(&normals.view, wgpu::Color::TRANSPARENT));
    }
    if let Some(motion) = &targets.motion {
        colors.push(clear(&motion.view, wgpu::Color::TRANSPARENT));
    }
    if let Some(screen) = &targets.screen_lighting {
        // Two passes: four Rgba16Float attachments alone reach the 32-byte
        // per-sample colour attachment limit.
        let [shadow, ao, indirect, reflection] = screen.targets();
        let color = |v: [f32; 4]| wgpu::Color {
            r: f64::from(v[0]),
            g: f64::from(v[1]),
            b: f64::from(v[2]),
            a: f64::from(v[3]),
        };
        let d = crate::targets::SCREEN_LIGHTING_DEFAULTS;
        for pair in [
            [(shadow, d[0]), (ao, d[1])],
            [(indirect, d[2]), (reflection, d[3])],
        ] {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("engine clear screen lighting"),
                color_attachments: &[
                    clear(&pair[0].0.view, color(pair[0].1)),
                    clear(&pair[1].0.view, color(pair[1].1)),
                ],
                ..Default::default()
            });
        }
    }
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("engine clear"),
        color_attachments: &colors,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth.view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
}
