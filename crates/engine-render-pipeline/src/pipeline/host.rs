//! Host hooks and the per-view frame input and report types.

use crate::builtin::mesh::SceneMesh;
use crate::context::OutputTarget;
use crate::error::{BoxResult, bail};
use crate::feature::ResolvedFeatures;
use crate::lighting::LightingReport;
use crate::lights::LightList;
use crate::targets::Target;
use crate::view::{ViewData, ViewId};
use crate::visibility::VisibilityReport;
use bevy_ecs::world::World;
use engine_render_wgpu::GpuContext;

/// Host-side work interleaved with the pipeline's stages.
pub trait HostStages {
    /// Called after the Transparent stage, once render-size scene colour,
    /// depth and (when needed) motion are complete and submitted. Return
    /// [`HostUpscale::Upscaled`] with an output-size HDR view to replace the
    /// Upscale stage (DLSS), [`HostUpscale::NotHandled`] to run it, or
    /// [`HostUpscale::Abort`] to stop this view's frame without output.
    ///
    /// # Errors
    ///
    /// The implementation's own failure, which fails the frame. The default never
    /// fails.
    fn upscale(&mut self, _gpu: &GpuContext, _scene: &SceneTextures<'_>) -> BoxResult<HostUpscale> {
        Ok(HostUpscale::NotHandled)
    }

    /// Ordered painter items of a host node. None retains whole-node execution.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn overlay_items(
        &mut self,
        _node: &str,
        _view: &ViewData,
    ) -> BoxResult<Option<Vec<crate::OverlayItem>>> {
        Ok(None)
    }

    /// Initialize the host's shared painter stream before any producer draws.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn begin_overlay(&mut self, _gpu: &GpuContext, _target: &OutputTarget) -> BoxResult<()> {
        Ok(())
    }

    /// Draw one batch of `node`'s ordered items into `target`.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default always fails, because a host that
    /// returns items must implement this.
    fn overlay_batch(
        &mut self,
        _node: &str,
        _gpu: &GpuContext,
        _target: &OutputTarget,
        _batch: crate::OverlayBatch<'_>,
    ) -> BoxResult<()> {
        bail!("ordered host overlay did not implement overlay_batch")
    }

    /// Execute a host overlay node (for example [`names::SPRITES`](super::names::SPRITES)) into
    /// `target`. Earlier stage work is already submitted.
    ///
    /// # Errors
    ///
    /// The implementation's own failure. The default never fails.
    fn overlay(&mut self, _node: &str, _gpu: &GpuContext, _target: &OutputTarget) -> BoxResult<()> {
        Ok(())
    }
}

/// A host without stage hooks.
pub struct NoHost;
impl HostStages for NoHost {}

/// What the host's upscale hook did.
pub enum HostUpscale {
    /// Run the built-in Upscale stage.
    NotHandled,
    /// An output-size `Rgba16Float`-compatible HDR view the rest of the
    /// frame reads.
    Upscaled(wgpu::TextureView),
    /// Stop this view's frame without output.
    Abort,
}

/// Render-size scene textures handed to [`HostStages::upscale`].
pub struct SceneTextures<'a> {
    /// HDR scene colour.
    pub hdr: &'a Target,
    /// Scene depth.
    pub depth: &'a Target,
    /// Motion vectors, when needed.
    pub motion: Option<&'a Target>,
    /// Effective reset, including an earlier aborted attempt or resize.
    pub reset_history: bool,
    /// Size of these textures in pixels.
    pub render_size: [u32; 2],
    /// Size the upscaled image should have.
    pub output_size: [u32; 2],
}

/// Everything one view renders this frame.
pub struct SceneFrame<'a> {
    /// The view to render.
    pub view: &'a ViewData,
    /// The built-in path's mesh draws.
    pub meshes: &'a [SceneMesh<'a>],
    /// The view's lights.
    pub lights: &'a LightList,
    /// The extracted ECS world, for features.
    pub world: Option<&'a World>,
}

/// What one view's frame did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewReport {
    /// The rendered view; `None` for overlay-only work.
    pub view: Option<ViewId>,
    /// Unique per-view scene evaluation attempt; absent for overlay-only work.
    pub evaluation_id: Option<u64>,
    /// Mesh draws submitted to the built-in path.
    pub draws: usize,
    /// Instanced draw calls and instances (built-ins and features that
    /// called [`FeatureContext::record_draws`](crate::FeatureContext::record_draws)).
    pub draw_calls: usize,
    /// Instances drawn by [`Self::draw_calls`].
    pub instances: usize,
    /// What every feature did in the frame.
    pub features: ResolvedFeatures,
    /// Light culling, clustering and shadow allocation of the frame.
    pub lighting: LightingReport,
    /// The host aborted the frame in its upscale hook.
    pub aborted: bool,
    /// Optional Hi-Z camera visibility outcome for the scene view.
    pub visibility: VisibilityReport,
}
