//! Conversion of a validated frame into neutral draw commands.

use super::super::cache::address;
use super::{BuiltFrame, CAMERA_SLOT, RenderStats, SpriteRenderer};
use crate::error::{Context, Result};
use crate::{CameraView, PixelRect as CameraRect};
use engine_project::rendering3d::{LightingFrame2D, MaterialSnapshot, StreamFrame};
use engine_project::runtime::{BlendMode, Draw, DrawSpace, RenderFrame};
use engine_render::{DrawCommand, DrawState, DrawUniform, MeshHandle, PixelRect, RenderBackend};
use engine_render_pipeline::sprite_lighting::SpriteLightingUniform;
use std::collections::BTreeMap;

/// Where the materials of one frame's draws come from.
struct MaterialSources<'a> {
    materials: &'a BTreeMap<String, MaterialSnapshot>,
    lighting: Option<&'a LightingFrame2D>,
    prepared: BTreeMap<String, SpriteLightingUniform>,
}

impl<B: RenderBackend> SpriteRenderer<B> {
    /// Validate, sync caches and convert `frame` for a target of `size`.
    pub(crate) fn build(&mut self, frame: &RenderFrame, size: (u32, u32)) -> Result<BuiltFrame> {
        let built = self.build_with_materials(frame, size, &Default::default(), None, &[])?;
        self.materials
            .retire_lit(&mut self.device, &BTreeMap::new())?;
        Ok(built)
    }

    pub(super) fn build_with_materials(
        &mut self,
        frame: &RenderFrame,
        size: (u32, u32),
        materials: &BTreeMap<String, MaterialSnapshot>,
        lighting: Option<&LightingFrame2D>,
        streams: &[StreamFrame],
    ) -> Result<BuiltFrame> {
        let camera = CameraView::new(&frame.camera, size.0, size.1)?;
        let prepared = lighting
            .map(|lit| self.prepare_lighting(frame, lit))
            .transpose()?
            .unwrap_or_default();
        let extra: Vec<_> = lighting
            .into_iter()
            .flat_map(|lit| lit.materials.values())
            .flat_map(|m| [&m.metallic_roughness_texture, &m.normal_texture])
            .flatten()
            .cloned()
            .collect();
        self.validate(frame, &camera, &extra)?;
        self.cache
            .update_streams(&mut self.device, &frame.draws, &extra, streams)?;
        let uploads = self
            .cache
            .sync_with_textures(&mut self.device, &frame.draws, &extra)?;
        let mut stats = RenderStats {
            mesh_uploads: uploads.meshes,
            texture_uploads: uploads.textures,
            ..Default::default()
        };
        let sources = MaterialSources {
            materials,
            lighting,
            prepared,
        };
        let cameras = [
            DrawUniform::from_pod("camera", CAMERA_SLOT, &camera.world),
            DrawUniform::from_pod("camera", CAMERA_SLOT, &camera.ui),
        ];
        let mut commands = self.device.make_frame();
        let mut painter = Vec::new();
        let mut previous = None;
        for draw in painter_order(&frame.draws) {
            let Some(scissor) = camera.scissor(draw.clip)? else {
                continue;
            };
            let Some(mesh) = self.cache.mesh_handle(&draw.mesh) else {
                continue; // empty mesh: nothing to draw
            };
            let state = draw_state(draw, scissor);
            let command = self.draw_command(draw, mesh, state, &camera, &cameras, &sources)?;
            let shader = command.shader;
            painter.push(engine_render_pipeline::OverlayItem {
                order: engine_render_pipeline::OverlayOrderKey {
                    ui: draw.space == DrawSpace::Ui,
                    layer: draw.layer,
                    id: draw.id.clone(),
                },
                token: commands.len() as u64,
            });
            commands.record(command)?;
            // A batch is a run of draws sharing pipeline state, texture, camera
            // and scissor; painter order is never changed to reduce them.
            let key = (
                shader,
                (sources.materials.contains_key(&draw.id)
                    || sources.prepared.contains_key(&draw.id))
                .then_some(draw.id.as_str()),
                state.pipeline_state(),
                draw.texture.as_ref().map(address),
                camera_index(draw.space),
                scissor_key(scissor),
            );
            if previous.as_ref() != Some(&key) {
                stats.batches += 1;
                previous = Some(key);
            }
            stats.draws += 1;
        }
        stats.cached_meshes = self.cache.mesh_count();
        stats.cached_textures = self.cache.texture_count();
        Ok(BuiltFrame {
            commands,
            stats,
            viewport: neutral_rect(camera.viewport),
            painter,
        })
    }

    /// The command of one visible draw, with its texture, camera matrix and
    /// material.
    fn draw_command(
        &mut self,
        draw: &Draw,
        mesh: MeshHandle,
        state: DrawState,
        camera: &CameraView,
        cameras: &[DrawUniform; 2],
        sources: &MaterialSources<'_>,
    ) -> Result<DrawCommand> {
        let texture = match &draw.texture {
            Some(texture) => Some(
                self.cache
                    .texture_handle(texture)
                    .context("texture missing from the cache")?,
            ),
            None => None,
        };
        // A presenter-supplied offset shifts the draw through its camera
        // matrix; offset-free draws share the frame's two camera uniforms.
        let uniform = if draw.offset == [0.0; 3] {
            cameras[camera_index(draw.space)].clone()
        } else {
            DrawUniform::from_pod(
                "camera",
                CAMERA_SLOT,
                &camera.world_with_offset(draw.offset),
            )
        };
        let mut command = DrawCommand::new(self.shader, mesh)
            .with_state(state)
            .with_uniform(uniform);
        if let Some(material) = sources.materials.get(&draw.id) {
            let matrix = if draw.space == DrawSpace::World {
                camera.world_with_offset(draw.offset)
            } else {
                camera.ui
            };
            let (shader, uniforms) = self.materials.material(
                &mut self.device,
                &draw.id,
                material,
                glam::Mat4::from_cols_array(&matrix),
            )?;
            command.shader = shader;
            command.uniforms = uniforms;
        }
        if let Some(lit) = sources.lighting.and_then(|lit| lit.materials.get(&draw.id)) {
            let (shader, uniforms) = self.materials.lit_material(
                &mut self.device,
                &draw.id,
                lit,
                glam::Mat4::from_cols_array(&camera.world),
                &sources.prepared[&draw.id],
            )?;
            command.shader = shader;
            command.uniforms = uniforms;
            command.data_textures = [
                lit.metallic_roughness_texture
                    .as_ref()
                    .and_then(|tex| self.cache.texture_handle(tex)),
                lit.normal_texture
                    .as_ref()
                    .and_then(|tex| self.cache.texture_handle(tex)),
            ];
        }
        command.texture = texture;
        Ok(command)
    }
}

/// The draws in painter order.
fn painter_order(frame_draws: &[Draw]) -> Vec<&Draw> {
    let mut draws: Vec<&Draw> = frame_draws.iter().collect();
    // Stable IDs make equal-layer draws independent of ECS iteration order.
    draws.sort_by(|a, b| {
        (a.space == DrawSpace::Ui, a.layer, &a.id).cmp(&(b.space == DrawSpace::Ui, b.layer, &b.id))
    });
    draws
}

/// Index of the camera uniform a draw in `space` uses.
fn camera_index(space: DrawSpace) -> usize {
    match space {
        DrawSpace::World => 0,
        DrawSpace::Ui => 1,
    }
}

/// The pipeline state of `draw`, scissored to `scissor`.
fn draw_state(draw: &Draw, scissor: CameraRect) -> DrawState {
    DrawState {
        blend: match draw.state.blend {
            BlendMode::StraightAlpha => engine_render::BlendMode::StraightAlpha,
            _ => engine_render::BlendMode::Opaque,
        },
        depth_test: draw.state.depth_test,
        depth_write: draw.state.depth_write,
        cull: engine_render::CullMode::None,
        scissor: Some(neutral_rect(scissor)),
    }
}

fn neutral_rect(rect: CameraRect) -> PixelRect {
    PixelRect::new(rect.x, rect.y, rect.width, rect.height)
}

fn scissor_key(rect: CameraRect) -> (u32, u32, u32, u32) {
    (rect.x, rect.y, rect.width, rect.height)
}
