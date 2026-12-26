//! The renderer-reported state of the active 3D camera view.
use super::*;

impl Runtime {
    /// The renderer-reported post-processing state of the active camera
    /// view. Before any 3D frame the state is `not_rendered` and the summary
    /// is what the authored data resolves to at the camera; `None` without
    /// an active 3D camera.
    pub fn post_status(&self) -> Option<crate::post::PostStatus> {
        let world = self.app.world();
        let (entity, _) = active_camera3d(world)?;
        let mut status = world
            .get_resource::<crate::post::PostControl>()
            .map(|control| control.status.clone())
            .unwrap_or_default();
        if status.state == RenderPipelineState::NotRendered {
            let frame = self.extract_post(entity, false).ok()?;
            let position = crate::world_transform(world, entity)
                .map(|t| [t.matrix[3][0], t.matrix[3][1], t.matrix[3][2]])
                .unwrap_or_default();
            let resolved =
                crate::post::resolve_post(frame.camera.as_ref(), &frame.volumes, position);
            status = crate::post::PostStatus::of(resolved.as_ref(), frame.volumes.len());
        }
        Some(status)
    }
    /// The renderer-reported render feature state of the active camera.
    /// Before any 3D frame (for example headless runs) the effective
    /// overrides are reported with state `not_rendered` and whatever feature
    /// list the host published; `None` without an active 3D camera.
    ///
    /// An enabled `FogVolume` turns `engine.fog` on unless the camera's
    /// `render_features` name it, as the renderer does for a frame with volumes.
    pub fn render_pipeline_status(&self) -> Option<RenderPipelineStatus> {
        let world = self.app.world();
        let (_, camera) = active_camera3d(world)?;
        let mut status = world
            .get_resource::<RenderPipelineControl>()
            .map(|control| control.status.clone())
            .unwrap_or_default();
        status.overrides = if let Some(settings) = camera.weather {
            let mut resolved = camera.clone();
            weather::atmosphere(&mut resolved, settings, self.elapsed);
            resolved.effective_render_features()
        } else {
            camera.effective_render_features()
        };
        if fog_volumes::any_enabled(world) {
            status.overrides.entry(FOG_FEATURE.into()).or_insert(true);
        }
        Some(status)
    }
    /// The renderer-reported ray-traced lighting of the active camera view.
    /// Before any 3D frame the state is `not_rendered` and every effect the
    /// camera's `RayTracing` enables reads `fallback` ("not rendered yet");
    /// `None` without an active 3D camera.
    pub fn ray_tracing_status(&self) -> Option<crate::raytracing::RayTracingReport> {
        let world = self.app.world();
        let (entity, _) = active_camera3d(world)?;
        if let Some(status) = world
            .get_resource::<crate::raytracing::RayTracingControl>()
            .and_then(|control| control.status.clone())
        {
            return Some(status);
        }
        let authored = world.get::<crate::raytracing::RayTracing>(entity);
        let effect = |name: &str, enabled: bool| crate::raytracing::RtEffectReport {
            effect: name.into(),
            mode: if enabled { "fallback" } else { "disabled" }.into(),
            denoised: false,
            fallback: None,
            reason: Some(if enabled {
                "no frame has been rendered".into()
            } else {
                "disabled in settings".into()
            }),
        };
        let rt = authored.cloned().unwrap_or_default();
        Some(crate::raytracing::RayTracingReport {
            tier: "unavailable".into(),
            reason: Some("no frame has been rendered".into()),
            effects: vec![
                effect("shadows", rt.shadows.enabled),
                effect("ambient_occlusion", rt.ambient_occlusion.enabled),
                effect("reflections", rt.reflections.enabled),
                effect("diffuse_gi", rt.diffuse_gi.enabled),
            ],
            ..Default::default()
        })
    }
    /// The renderer-reported lighting state of the active camera view.
    /// Before any 3D frame the state is `not_rendered` with the number of
    /// enabled authored lights; `None` without an active 3D camera.
    pub fn lighting_status(&self) -> Option<crate::lights::LightingStatus> {
        let world = self.app.world();
        active_camera3d(world)?;
        let mut status = world
            .get_resource::<crate::lights::LightingControl>()
            .map(|control| control.status.clone())
            .unwrap_or_default();
        if status.state == RenderPipelineState::NotRendered {
            status.authored = extract_lights(world, None).map_or(0, |lights| lights.len() as u64);
        }
        Some(status)
    }
    /// The renderer-reported upscaler state. Before any 3D frame was presented
    /// (for example in headless runs) the request of the active camera is
    /// reported with state `not_rendered`; `None` without either.
    pub fn upscaler_status(&self) -> Option<UpscalerStatus> {
        let world = self.app.world();
        let (_, camera) = active_camera3d(world)?;
        let status = world.get_resource::<UpscalerControl>()?.status.clone();
        if status.state != UpscalerState::NotRendered {
            return Some(status);
        }
        Some(UpscalerStatus {
            requested: effective_upscaler(world, camera),
            ..status
        })
    }
    /// The renderer-reported frame generation state, like [`Self::upscaler_status`].
    pub fn frame_generation_status(&self) -> Option<FrameGenerationStatus> {
        let world = self.app.world();
        let (_, camera) = active_camera3d(world)?;
        let status = world
            .get_resource::<FrameGenerationControl>()?
            .status
            .clone();
        if status.state != FrameGenerationState::NotRendered {
            return Some(status);
        }
        Some(FrameGenerationStatus {
            requested: effective_frame_generation(world, camera),
            ..status
        })
    }
}
