//! Draw encoding of the mesh path: opaque, transparent, surface-material,
//! shadow, prepass, occluder-depth and visibility-diagnostic passes.

use super::{Batch, MeshRenderer, MeshViewState};
use crate::context::PipelineLayouts;
use crate::error::{Context, Result};
use crate::indirect::MaterialArena;
use crate::instancing::DrawStats;
use crate::shader::SurfaceOutput;
use engine_render_wgpu::GpuContext;
use std::mem::size_of_val;

impl MeshRenderer {
    /// Replay the frame's compacted opaque draws without depth testing.
    pub(crate) fn draw_visibility_diagnostic(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<()> {
        let output = state
            .indirect_output
            .as_ref()
            .context("the view has no compacted camera draws")?;
        pass.set_pipeline(&self.diagnostic);
        pass.set_bind_group(0, view, &[]);
        for index in 0..output.batches.len() {
            output.draw_batch(pass, index)?;
        }
        Ok(())
    }

    pub(crate) fn encode_visibility(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        adapter: &crate::visibility::HiZIndirect,
        masks: &engine_render_hiz::VisibilityOutput,
        state: &mut MeshViewState,
        layouts: &PipelineLayouts,
    ) -> Result<()> {
        use crate::visibility::InstanceSource;
        let stats = &mut state.upload_stats;
        let source = if let Some(scratch) = &mut state.scratch {
            let instances = state.instances.as_ref().context("missing mesh instances")?;
            InstanceSource::Resident {
                buffer: &instances.0,
                count: state.queries.len(),
                scratch,
                allocations: &mut stats.buffers,
            }
        } else {
            InstanceSource::Cpu(&state.opaque_instances)
        };
        let output = adapter.encode_source(
            gpu,
            encoder,
            masks,
            source,
            &state.visibility_batches,
            &layouts.instances,
        )?;
        if state.scratch.is_none() {
            stats.buffers += 5;
            if !state.opaque_instances.is_empty() {
                stats.writes += 1;
                stats.bytes += size_of_val(state.opaque_instances.as_slice()) as u64;
            }
        }
        state.indirect_output = Some(output);
        Ok(())
    }

    pub(crate) fn draw_occluder_depth(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(&self.occluder_depth);
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        for (mesh, index) in &state.occluders {
            mesh.draw(pass, *index..*index + 1);
            stats.draw_calls += 1;
            stats.instances += 1;
        }
        stats
    }

    /// Bind a batch's texture group (1) and dynamic material offsets (2).
    fn bind_batch_material(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        state: &MeshViewState,
        params: &wgpu::BindGroup,
        batch: &Batch,
    ) {
        let arena = MaterialArena::new(self.uniform_alignment, state.indirect);
        let offset = u64::from(batch.material) * arena.stride;
        pass.set_bind_group(1, &state.texture_groups[&batch.textures], &[]);
        if state.indirect {
            pass.set_bind_group(
                2,
                params,
                &[
                    offset as u32,
                    (offset + arena.indirect) as u32,
                    (offset + arena.maps) as u32,
                ],
            );
        } else {
            pass.set_bind_group(2, params, &[offset as u32, (offset + arena.maps) as u32]);
        }
    }

    /// The opaque built-in lit batches through their surface-material
    /// pipelines (shaded normal, roughness, F0 and colour). Draws the
    /// same compacted instances as [`Self::draw_opaque`] when Hi-Z indirect
    /// draws are active for SSR. Custom batches clear reconstruction coverage.
    pub fn draw_surface_material(
        &self,
        output: SurfaceOutput,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<DrawStats> {
        let mut stats = DrawStats::default();
        let (Some((_, _, instances)), Some((_, _, params))) = (&state.instances, &state.params)
        else {
            return Ok(stats);
        };
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        let mut current = None;
        let clear = self.clear_guides[usize::from(state.indirect)].as_ref();
        for (index, batch) in state.opaque.iter().enumerate() {
            let pipeline = match (batch.lit, output) {
                (false, SurfaceOutput::Specular) => continue,
                (false, SurfaceOutput::Diffuse) => clear.context("empty guide pipeline missing")?,
                (true, _) => self
                    .surface_pipeline(batch.program, output)
                    .context("lit surface pipeline missing")?,
            };
            let key = (batch.program, batch.lit);
            if current != Some(key) {
                pass.set_pipeline(pipeline);
                current = Some(key);
            }
            self.bind_batch_material(pass, state, params, batch);
            if batch.lightmapped {
                batch.mesh.bind_uv2(pass);
            }
            // Reconstruction precedes Hi-Z compaction, like the normal prepass.
            match state
                .indirect_output
                .as_ref()
                .filter(|_| output == SurfaceOutput::Specular)
            {
                Some(output) => {
                    for segment in state.indirect_ranges[index].clone() {
                        output.draw_batch(pass, segment)?;
                        stats.draw_calls += 1;
                    }
                    stats.instances += batch.instances.len();
                }
                None => {
                    batch.mesh.draw(pass, batch.instances.clone());
                    stats.draw_calls += 1;
                    stats.instances += batch.instances.len();
                }
            }
        }
        Ok(stats)
    }

    fn draw_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        batches: &[Batch],
        transparent: bool,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let (Some((_, _, instances)), Some((_, _, params))) = (&state.instances, &state.params)
        else {
            return stats;
        };
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        let mut current = None;
        for batch in batches {
            let Some(pipeline) = self.pipeline(batch.program, transparent) else {
                continue;
            };
            if current != Some(batch.program) {
                pass.set_pipeline(pipeline);
                current = Some(batch.program);
            }
            self.bind_batch_material(pass, state, params, batch);
            if batch.lightmapped {
                batch.mesh.bind_uv2(pass);
            }
            batch.mesh.draw(pass, batch.instances.clone());
            stats.draw_calls += 1;
            stats.instances += batch.instances.len();
        }
        stats
    }

    pub fn draw_opaque(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> Result<DrawStats> {
        let Some(output) = &state.indirect_output else {
            return Ok(self.draw_batches(pass, view, state, &state.opaque, false));
        };
        let Some((_, _, params)) = &state.params else {
            return Ok(DrawStats::default());
        };
        let mut stats = DrawStats::default();
        pass.set_bind_group(0, view, &[]);
        let mut current = None;
        for (batch, segments) in state.opaque.iter().zip(&state.indirect_ranges) {
            let Some(pipeline) = self.pipeline(batch.program, false) else {
                continue;
            };
            if current != Some(batch.program) {
                pass.set_pipeline(pipeline);
                current = Some(batch.program);
            }
            self.bind_batch_material(pass, state, params, batch);
            for index in segments.clone() {
                output.draw_batch(pass, index)?;
                stats.draw_calls += 1;
            }
            // The GPU survivor count is not read back synchronously. This is
            // the candidate count, not a claim about drawn instances.
            stats.instances += batch.instances.len();
        }
        Ok(stats)
    }

    pub fn draw_transparent(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
    ) -> DrawStats {
        self.draw_batches(pass, view, state, &state.transparent, true)
    }

    /// Depth-only casters into one atlas tile.
    pub fn draw_shadow(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        offset: u32,
        visible: Option<impl Fn(u32) -> bool>,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(&self.shadow);
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(1, &self.shadow_index.1, &[offset]);
        pass.set_bind_group(3, instances, &[]);
        if let Some(shadows) = &state.shadow_base {
            for (mesh, index) in shadows {
                if visible.as_ref().is_some_and(|keep| !keep(*index)) {
                    continue;
                }
                mesh.draw(pass, *index..*index + 1);
                stats.draw_calls += 1;
                stats.instances += 1;
            }
        } else {
            for batch in state.opaque.iter().filter(|b| b.casts) {
                let mut draw = |range: std::ops::Range<u32>| {
                    stats.draw_calls += 1;
                    stats.instances += range.len();
                    batch.mesh.draw(pass, range);
                };
                match &visible {
                    Some(keep) => visible_runs(batch.instances.clone(), keep, draw),
                    None => draw(batch.instances.clone()),
                }
            }
        }
        stats
    }

    /// Opaque meshes with an engine prepass pipeline (motion or normals).
    pub fn draw_prepass(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view: &wgpu::BindGroup,
        state: &MeshViewState,
        normals: bool,
    ) -> DrawStats {
        let mut stats = DrawStats::default();
        let Some((_, _, instances)) = &state.instances else {
            return stats;
        };
        pass.set_pipeline(if normals { &self.normals } else { &self.motion });
        pass.set_bind_group(0, view, &[]);
        pass.set_bind_group(3, instances, &[]);
        for batch in &state.opaque {
            stats.instances += batch.instances.len();
            if !normals
                && let Some((_, current)) = &batch.mesh.motion
            {
                // Shared current geometry may have distinct prior poses per instance.
                for index in batch.instances.clone() {
                    if let Some(previous) = state.prior_vertices.get(&index) {
                        pass.set_pipeline(&self.deformed);
                        pass.set_vertex_buffer(1, previous.slice(..));
                    } else {
                        pass.set_pipeline(&self.reset_motion);
                    }
                    batch.mesh.draw_vertices(pass, index..index + 1, current);
                    stats.draw_calls += 1;
                }
                pass.set_pipeline(&self.motion);
            } else {
                batch.mesh.draw(pass, batch.instances.clone());
                stats.draw_calls += 1;
            }
        }
        stats
    }
}

// Keep instance offsets stable without compacting or uploading another buffer.
fn visible_runs(
    range: std::ops::Range<u32>,
    keep: impl Fn(u32) -> bool,
    mut draw: impl FnMut(std::ops::Range<u32>),
) {
    let mut start = range.start;
    let end = range.end;
    for index in range {
        if !keep(index) {
            if start < index {
                draw(start..index);
            }
            start = index + 1;
        }
    }
    if start < end {
        draw(start..end);
    }
}

#[test]
fn shadow_runs_keep_original_instance_indices_and_holes() {
    let mut runs = Vec::new();
    visible_runs(4..12, |i| !matches!(i, 4 | 7 | 8 | 10), |r| runs.push(r));
    assert_eq!(runs, [5..7, 9..10, 11..12]);
    visible_runs(0..8, |_| false, |_| panic!("no survivors"));
}
