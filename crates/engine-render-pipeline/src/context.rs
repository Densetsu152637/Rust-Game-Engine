//! What a feature sees: device, encoder, view data, frame textures and the
//! stage's input/output.

use crate::error::{Context, Error, Result, bail, ensure};
use crate::feature::Stage;
use crate::instancing::DrawStats;
use crate::presentation_motion::PresentationInterpolation;
use crate::shader::ShaderComposer;
use crate::targets::{FrameTargets, Target};
use crate::view::{ViewData, Viewport};
use bevy_ecs::world::World;
use engine_render_wgpu::GpuContext;

/// Bind group layouts features build pipelines against.
pub struct PipelineLayouts {
    /// `engine::view` (group 0): view uniform, light list, shadows, atlas.
    pub view: wgpu::BindGroupLayout,
    /// `engine::mesh` instances (group 3): `array<EngineInstance>`.
    pub instances: wgpu::BindGroupLayout,
    /// `engine::material` textures (group 1).
    pub material_textures: wgpu::BindGroupLayout,
    /// `engine::material` uniforms (group 2, dynamic offsets).
    pub material_params: wgpu::BindGroupLayout,
    /// Optional native IBL layouts; legacy feature/sprite layouts stay unchanged.
    pub indirect_material: Option<crate::indirect::IndirectMaterialLayouts>,
}

/// Passed to [`crate::PipelineFeature::prepare`] once per device.
pub struct FeatureSetup<'a> {
    /// The device and queue the feature creates its objects on.
    pub gpu: &'a GpuContext,
    /// The shared bind group layouts.
    pub layouts: &'a PipelineLayouts,
    /// Engine modules (and the 3D `engine::material`); compose feature
    /// shaders that `#import engine::view` with it.
    pub composer: &'a ShaderComposer,
}

/// The target the output and overlay stages draw into.
#[derive(Clone, Debug)]
pub struct OutputTarget {
    /// The view to draw into.
    pub view: wgpu::TextureView,
    /// Format of the target.
    pub format: wgpu::TextureFormat,
    /// Full target size in pixels.
    pub size: [u32; 2],
    /// Where the 3D view lands in the target (letterboxing outside it).
    pub viewport: Viewport,
}

/// Readable final display image and a distinct full-size render destination.
/// sRGB texture views decode on sampling/encode on write; other formats keep
/// the output producer's existing numerical colour contract.
pub struct CompositeIo {
    /// The fully composed image to read.
    pub source: wgpu::TextureView,
    /// The image to write; a different texture from `source`.
    pub destination: wgpu::TextureView,
    /// Format of both images.
    pub format: wgpu::TextureFormat,
    /// Size of both images in pixels.
    pub size: [u32; 2],
}

/// An externally produced, UI-free display image for late presentation.
pub struct PresentationInput<'a> {
    /// The image to present.
    pub view: &'a wgpu::TextureView,
    /// Size of the image in pixels.
    pub size: [u32; 2],
}

/// Frame textures and stage I/O of one view, shared by its features.
#[derive(Default)]
pub(crate) struct FrameIo {
    /// Taken from the view state for the frame and returned after it.
    pub targets: Option<FrameTargets>,
    /// Index of the render-size scene colour: 0 = hdr, 1 = scene_scratch.
    pub scene_index: usize,
    /// HDR colour the next post/tonemap feature reads.
    pub current_hdr: Option<wgpu::TextureView>,
    /// Which texture `current_hdr` is.
    pub source: HdrSource,
    pub output: Option<OutputTarget>,
    pub composite: Option<crate::targets::CompositeTargets>,
    pub composite_index: usize,
    pub final_output: Option<OutputTarget>,
    /// The fog `engine.fog` published, until the pipeline binds it.
    pub fog: Option<crate::fog::FogInputs>,
    /// The clouds `engine.clouds` published in this frame; part of every later fog.
    pub clouds: Option<crate::clouds::CloudSurfaceUniform>,
}

impl FrameIo {
    /// The current render-size scene colour and a distinct destination, which
    /// becomes the scene colour (the pair an opaque effect reads and writes).
    pub(crate) fn swap_scene(
        &mut self,
        device: &wgpu::Device,
    ) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        let targets = self.targets.as_mut().context("no scene targets")?;
        #[allow(clippy::expect_used)] // Invariant: index 1 implies the scratch exists.
        let source = if self.scene_index == 0 {
            targets.hdr.view.clone()
        } else {
            targets
                .scene_scratch
                .as_ref()
                .expect("scene source exists")
                .view
                .clone()
        };
        let destination = if self.scene_index == 0 {
            targets.ensure_scene_scratch(device).view.clone()
        } else {
            targets.hdr.view.clone()
        };
        self.scene_index = 1 - self.scene_index;
        Ok((source, destination))
    }
}

/// Which texture holds the current HDR colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HdrSource {
    #[default]
    Scene,
    Upscaled,
    /// Supplied by the host (for example the DLSS output); not readable back.
    Host,
    Post(usize),
}

/// Per-frame, per-view context of [`crate::PipelineFeature::encode`].
pub struct FeatureContext<'a> {
    /// The device and queue of the pipeline.
    pub gpu: &'a GpuContext,
    /// Encoder of the current stage segment; submitted in stage order.
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// The stage being encoded.
    pub stage: Stage,
    /// The data of the view being rendered.
    pub view: &'a ViewData,
    /// `engine::view` bind group of this view (group 0). In the Shadow stage
    /// its `engine_shadow_atlas` is a 1x1 placeholder, because the atlas is
    /// being rendered.
    pub view_bind_group: &'a wgpu::BindGroup,
    /// The shared bind group layouts.
    pub layouts: &'a PipelineLayouts,
    /// The extracted ECS world, when the host supplies one. Read only.
    pub world: Option<&'a World>,
    pub(crate) shadows: Option<&'a crate::lighting::ViewLighting>,
    pub(crate) io: &'a mut FrameIo,
    pub(crate) stats: &'a mut DrawStats,
    pub(crate) name: &'a str,
}

impl<'a> FeatureContext<'a> {
    /// Tick positions and redraw fraction supplied by the presenter, if available.
    pub fn interpolation(&self) -> Option<&PresentationInterpolation> {
        self.world?.get_resource()
    }

    /// Name of the running feature.
    pub fn feature_name(&self) -> &str {
        self.name
    }

    fn targets(&self) -> Result<&FrameTargets> {
        match self.io.targets.as_ref() {
            Some(targets) => Ok(targets),
            None => bail!("{}: this frame has no 3D view (2D-only frame)", self.name),
        }
    }

    fn scene_stage(&self) -> Result<()> {
        ensure!(
            matches!(
                self.stage,
                Stage::Prepare
                    | Stage::Shadow
                    | Stage::Prepass
                    | Stage::OccluderDepth
                    | Stage::Visibility
                    | Stage::Opaque
                    | Stage::Sky
                    | Stage::Transparent
            ),
            "{}: scene targets are written in the scene stages, not {}",
            self.name,
            self.stage.name()
        );
        Ok(())
    }

    /// Allocated shared shadow-atlas views, in `engine_shadows` order.
    /// Shadow stage only. `engine.shadows` is the master switch: disabling it
    /// yields an empty slice, including for custom writers. For replacement
    /// casters keep it enabled and disable individual meshes' `cast_shadows`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Shadow stage.
    pub fn shadow_views(&self) -> Result<&[crate::ShadowRenderView]> {
        ensure!(
            self.stage == Stage::Shadow,
            "{}: shadow_views is for the shadow stage",
            self.name
        );
        Ok(self
            .shadows
            .map_or(&[], |lighting| lighting.draws.as_slice()))
    }

    /// Begin a depth-only pass loading an allocated shadow tile. The pipeline
    /// has already cleared its layer once. Sets the tile viewport/scissor and
    /// binds group 0 with the placeholder atlas so sampling cannot alias the
    /// depth attachment. Use `shadow_views()[index].view.clip_from_world` (or
    /// `engine_shadows[index].clip_from_world`) for caster positions.
    ///
    /// Shadow stage only; rejects unallocated indices. Keep the supplied
    /// viewport/scissor and Load/Store semantics when adding custom casters.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Shadow stage or for an unallocated
    /// `index`, and [`Error::Missing`] if the view has no shadow atlas.
    pub fn shadow_pass(&mut self, label: &str, index: usize) -> Result<wgpu::RenderPass<'static>> {
        let view = *self.shadow_views()?.get(index).ok_or_else(|| {
            Error::Invalid(format!(
                "{}: shadow view index {index} is not allocated",
                self.name
            ))
        })?;
        let lighting = self
            .shadows
            .ok_or_else(|| Error::Missing(format!("{}: no shadow atlas", self.name)))?;
        let target = &lighting.atlas().layer_views[view.layer as usize];
        let mut pass = self
            .encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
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
            })
            .forget_lifetime();
        let size = view.size as f32;
        pass.set_viewport(view.x as f32, view.y as f32, size, size, 0.0, 1.0);
        pass.set_scissor_rect(view.x, view.y, view.size, view.size);
        pass.set_bind_group(0, self.view_bind_group, &[]);
        Ok(pass)
    }

    /// HDR scene colour (`Rgba16Float`, render size).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] in a frame without a 3D view.
    pub fn hdr(&self) -> Result<&Target> {
        Ok(&self.targets()?.hdr)
    }

    /// The current render-size HDR scene colour after any opaque effects.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] in a frame without a 3D view.
    ///
    /// # Panics
    ///
    /// Only if the pipeline selected a scene scratch image it never allocated.
    pub fn scene_color(&self) -> Result<&Target> {
        let targets = self.targets()?;
        Ok(targets.scene_color(self.io.scene_index))
    }

    /// Full-image source and distinct destination for an opaque HDR effect.
    /// Call once per effect; the returned destination becomes scene colour.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the OpaqueEffects stage and
    /// [`Error::Missing`] without scene targets.
    ///
    /// # Panics
    ///
    /// Only if the pipeline selected a scene scratch image it never allocated.
    pub fn opaque_effect_io(&mut self) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        ensure!(
            self.stage == Stage::OpaqueEffects,
            "{}: opaque_effect_io is for opaque_effects",
            self.name
        );
        let device = self.gpu.device.clone();
        self.io.swap_scene(&device)
    }

    /// Render-size RGBA16F normal/roughness, specular F0 and diffuse
    /// albedo after the optional RT guide prepass. Absent when the normal
    /// prepass or opaque pass is disabled or later decals would change the material.
    pub fn rt_guides(&self) -> Option<&[Target; 3]> {
        self.io.targets.as_ref()?.rt_guides.as_ref()
    }

    /// The shaded surface description of the built-in lit materials
    /// ([`crate::SurfaceMaterial`]); `None` unless `engine.ssr` runs in this
    /// view. Written by `engine.surface_material` in the OpaqueEffects stage
    /// (after Opaque and Sky, before `engine.ssr`), so it is valid for
    /// `engine.ssr` and later features of that stage and for later stages.
    pub fn surface_material(&self) -> Option<&crate::SurfaceMaterial> {
        self.io.targets.as_ref()?.surface_material.as_ref()
    }

    /// Scene depth (`Depth32Float`, render size). Complete after the
    /// Transparent stage; sampled reads are valid outside passes writing it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] in a frame without a 3D view.
    pub fn depth(&self) -> Result<&Target> {
        Ok(&self.targets()?.depth)
    }

    /// World normals (`Rgba16Float`); `None` unless a running feature
    /// declared `needs.normals`. Written by `engine.prepass.normals`.
    pub fn normals(&self) -> Option<&Target> {
        self.io.targets.as_ref()?.normals.as_ref()
    }

    /// The screen-lighting inputs ([`crate::ScreenLighting`]); `None`
    /// unless a running feature declared `needs.screen_lighting`. Write them
    /// in the Prepass stage (storage writes or copies, without binding the
    /// view group in the same pass); `engine::lighting` reads them in the
    /// Opaque and Transparent stages.
    pub fn screen_lighting(&self) -> Option<&crate::ScreenLighting> {
        self.io.targets.as_ref()?.screen_lighting.as_ref()
    }

    /// Motion vectors (`Rg16Float`, render pixels); `None` unless a feature
    /// or the host needs motion. Written by `engine.prepass.motion`.
    pub fn motion(&self) -> Option<&Target> {
        self.io.targets.as_ref()?.motion.as_ref()
    }

    /// The size in pixels the scene is rendered at.
    pub fn render_size(&self) -> [u32; 2] {
        self.view.render_size
    }

    /// A render pass over HDR colour and scene depth (both loaded and
    /// stored) with the viewport set to the render size. Scene stages only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the scene stages (Prepare to Transparent,
    /// except OpaqueEffects) or in a frame without a 3D view.
    ///
    /// # Panics
    ///
    /// Only if the pipeline selected a scene scratch image it never allocated.
    pub fn scene_pass(&mut self, label: &str) -> Result<wgpu::RenderPass<'static>> {
        self.scene_stage()?;
        let targets = self.targets()?;
        let (hdr, depth) = (self.scene_color()?.view.clone(), targets.depth.view.clone());
        let pass = self.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &hdr,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        Ok(pass.forget_lifetime())
    }

    /// `(source, destination)` for an HDR post-processing feature: read the
    /// current HDR colour, write the full output-size destination (which
    /// becomes current). PostProcess stage only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the PostProcess stage and
    /// [`Error::Missing`] without an HDR colour or a 3D view.
    pub fn post_process_io(&mut self) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        ensure!(
            self.stage == Stage::PostProcess,
            "{}: post_process_io is for the post_process stage",
            self.name
        );
        let source =
            self.io.current_hdr.clone().ok_or_else(|| {
                Error::Missing(format!("{}: no HDR colour this frame", self.name))
            })?;
        let index = match self.io.source {
            HdrSource::Post(0) => 1,
            _ => 0,
        };
        let device = self.gpu.device.clone();
        let targets = self
            .io
            .targets
            .as_mut()
            .ok_or_else(|| Error::Missing(format!("{}: no 3D view this frame", self.name)))?;
        let destination = targets.ensure_post(&device, index).view.clone();
        self.io.current_hdr = Some(destination.clone());
        self.io.source = HdrSource::Post(index);
        Ok((source, destination))
    }

    /// `(render-size HDR, output-size destination)` for an upscale feature;
    /// the destination becomes the current HDR colour. Upscale stage only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Upscale stage and
    /// [`Error::Missing`] without a 3D view.
    ///
    /// # Panics
    ///
    /// Only if the pipeline selected a scene scratch image it never allocated.
    pub fn upscale_io(&mut self) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        ensure!(
            self.stage == Stage::Upscale,
            "{}: upscale_io is for the upscale stage",
            self.name
        );
        let device = self.gpu.device.clone();
        let targets = self
            .io
            .targets
            .as_mut()
            .ok_or_else(|| Error::Missing(format!("{}: no 3D view this frame", self.name)))?;
        #[allow(clippy::expect_used)] // Invariant: index 1 implies the scratch exists.
        let source = if self.io.scene_index == 0 {
            targets.hdr.view.clone()
        } else {
            targets
                .scene_scratch
                .as_ref()
                .expect("scene source exists")
                .view
                .clone()
        };
        let destination = targets.ensure_upscaled(&device).view.clone();
        self.io.current_hdr = Some(destination.clone());
        self.io.source = HdrSource::Upscaled;
        Ok((source, destination))
    }

    /// Read the fully composed image and write a distinct destination, which
    /// becomes current. Composite stage only; valid in both 2D and 3D frames.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Composite stage and
    /// [`Error::Missing`] without an active composite or an output target.
    pub fn composite_io(&mut self) -> Result<CompositeIo> {
        ensure!(
            self.stage == Stage::Composite,
            "{}: composite_io is for the composite stage",
            self.name
        );
        let targets =
            self.io.composite.as_ref().ok_or_else(|| {
                Error::Missing(format!("{}: no active final composite", self.name))
            })?;
        let source = targets.colors[self.io.composite_index].view.clone();
        let next = 1 - self.io.composite_index;
        let destination = targets.colors[next].view.clone();
        self.io.composite_index = next;
        self.io.output.as_mut().context("no output target")?.view = destination.clone();
        Ok(CompositeIo {
            source,
            destination,
            format: targets.format,
            size: targets.size,
        })
    }

    /// The current HDR colour at the output size (Tonemap: the output
    /// operator's input).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if there is no HDR colour this frame.
    pub fn hdr_input(&self) -> Result<wgpu::TextureView> {
        self.io
            .current_hdr
            .clone()
            .ok_or_else(|| Error::Missing(format!("{}: no HDR colour this frame", self.name)))
    }

    /// The output target (Tonemap, Overlay and Composite stages).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Tonemap, Overlay and Composite stages
    /// and [`Error::Missing`] without an output target.
    pub fn output(&self) -> Result<&OutputTarget> {
        ensure!(
            matches!(
                self.stage,
                Stage::Tonemap | Stage::Overlay | Stage::Composite
            ),
            "{}: the output target is for tonemap, overlay and composite stages",
            self.name
        );
        self.io
            .output
            .as_ref()
            .ok_or_else(|| Error::Missing(format!("{}: no output target", self.name)))
    }

    /// A pass that clears the whole output target to opaque black and sets
    /// the viewport to the view's rectangle: what an output operator draws
    /// its fullscreen triangle in. Tonemap stage only.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] outside the Tonemap stage and
    /// [`Error::Missing`] without an output target.
    pub fn output_pass(&mut self, label: &str) -> Result<wgpu::RenderPass<'static>> {
        ensure!(
            self.stage == Stage::Tonemap,
            "{}: output_pass is for the tonemap stage",
            self.name
        );
        let output = self.output()?.clone();
        let mut pass = self
            .encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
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
            })
            .forget_lifetime();
        let v = output.viewport;
        pass.set_viewport(
            v.x as f32,
            v.y as f32,
            v.width as f32,
            v.height as f32,
            0.0,
            1.0,
        );
        Ok(pass)
    }

    /// Hand the fog of this view to `engine::fog` once the running feature returns.
    /// Clouds published before stay part of it.
    pub(crate) fn publish_fog(&mut self, mut inputs: crate::fog::FogInputs) {
        if let Some(clouds) = self.io.clouds {
            inputs.uniform.clouds = clouds;
        }
        self.io.fog = Some(inputs);
    }

    /// Hand the clouds of this view to the blended surfaces, through `engine::fog`, once
    /// the running feature returns. `engine.fog` runs later and adds its fog.
    pub(crate) fn publish_clouds(&mut self, clouds: crate::clouds::CloudSurfaceUniform) {
        self.io.clouds = Some(clouds);
        self.publish_fog(crate::fog::FogInputs {
            uniform: Box::new(crate::fog::FogViewUniform::none()),
            light: None,
        });
    }

    /// Add instanced draw statistics to this view's report.
    pub fn record_draws(&mut self, stats: DrawStats) {
        *self.stats += stats;
    }
}
