//! Camera projection, the `Camera3D` component and its view-wide lighting.
use super::{
    ATMOSPHERE_AERIAL_FEATURE, ATMOSPHERE_FEATURE, Atmosphere3D, CLOUD_SHADOWS_FEATURE,
    CLOUDS_FEATURE, Clouds3D, DECALS_FEATURE, DEPTH_OF_FIELD_FEATURE, Decal3D, DepthOfField3D,
    FOG_FEATURE, Fog3D, FrameGenerationSettings, MAX_DECALS_3D, MAX_RENDER_FEATURE_OVERRIDES,
    MOTION_BLUR_FEATURE, MotionBlur3D, SPATIAL_AA_FEATURE, SSR_FEATURE, ScreenSpaceReflections3D,
    SpatialAa3D, UpscalerSettings, valid_render_feature_name,
};
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Projection of a 3D camera.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Projection3D {
    /// Perspective projection.
    Perspective {
        /// Vertical field of view, in radians.
        fov_y_radians: f32,
        /// Near plane distance.
        near: f32,
        /// Far plane distance.
        far: f32,
    },
    /// Orthographic projection.
    Orthographic {
        /// Height of the view volume.
        height: f32,
        /// Near plane distance.
        near: f32,
        /// Far plane distance.
        far: f32,
    },
}
impl Default for Projection3D {
    fn default() -> Self {
        Self::Perspective {
            fov_y_radians: std::f32::consts::FRAC_PI_3,
            near: 0.1,
            far: 1000.0,
        }
    }
}

/// `engine.Camera3D`: a 3D camera.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Camera3D {
    /// Format version.
    pub version: u32,
    /// Projection.
    pub projection: Projection3D,
    /// Whether this is the camera in use.
    pub active: bool,
    /// Exposure and ambient lighting.
    pub lighting: SceneLighting,
    /// Temporal upscaling request for this camera's 3D scene. A request is not a
    /// claim: [`UpscalerStatus`](crate::rendering3d::UpscalerStatus) reports what the renderer actually did.
    pub upscaler: UpscalerSettings,
    /// Frame generation request; [`FrameGenerationStatus`](crate::rendering3d::FrameGenerationStatus) reports what ran.
    pub frame_generation: FrameGenerationSettings,
    /// Absent means off. `render_features["effects.dof"] = false` also disables it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth_of_field: Option<DepthOfField3D>,
    /// Absent means off. `render_features["effects.motion_blur"] = false` also disables it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub motion_blur: Option<MotionBlur3D>,
    /// Absent means off. `render_features["effects.spatial_aa"] = false` wins.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spatial_aa: Option<SpatialAa3D>,
    /// Absent means off. `render_features["engine.ssr"] = false` wins, and an
    /// enabled `engine.rt.reflections` replaces it for this camera when the host
    /// can ray trace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_space_reflections: Option<ScreenSpaceReflections3D>,
    /// Absent means off. Present enables `engine.atmosphere` and
    /// `engine.atmosphere.aerial` unless `render_features` says otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atmosphere: Option<Atmosphere3D>,
    /// Absent means off. Present enables `engine.fog` unless
    /// `render_features["engine.fog"] = false`. See docs/rendering-fog.md.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fog: Option<Fog3D>,
    /// Absent means off. Present enables `engine.clouds` unless
    /// `render_features["engine.clouds"] = false`, and `engine.clouds.shadows`
    /// with a `shadow_strength` above zero. See docs/rendering-clouds.md.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clouds: Option<Clouds3D>,
    /// Optional atmosphere, visibility and precipitation preset resolved at extraction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weather: Option<super::Weather3D>,
    /// Projected decals in world space, at most 64, drawn in list order (later
    /// on top). Empty means off. `render_features["engine.decals"] = false`
    /// wins. See docs/rendering-decals.md.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub decals: Vec<Decal3D>,
    /// Per-camera render feature overrides by stable feature name
    /// (`engine.opaque`, `world.terrain`, ...): `false` disables a feature in
    /// this camera's view, `true` enables one that is off by default. Names of
    /// features the renderer does not have are reported, not rejected
    /// (features register natively at runtime). [`RenderPipelineStatus`](crate::rendering3d::RenderPipelineStatus)
    /// reports the resolved state. Explicit values take precedence over
    /// automatic enabling by optional depth-of-field or motion-blur settings.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub render_features: BTreeMap<String, bool>,
}
impl Default for Camera3D {
    fn default() -> Self {
        Self {
            version: 1,
            projection: Projection3D::default(),
            active: true,
            lighting: SceneLighting::default(),
            upscaler: UpscalerSettings::default(),
            frame_generation: FrameGenerationSettings::default(),
            depth_of_field: None,
            motion_blur: None,
            spatial_aa: None,
            screen_space_reflections: None,
            atmosphere: None,
            fog: None,
            clouds: None,
            weather: None,
            decals: Vec::new(),
            render_features: BTreeMap::new(),
        }
    }
}

impl Camera3D {
    /// Effective per-view overrides, including optional camera effects.
    /// Explicit authored `render_features` values always win.
    pub fn effective_render_features(&self) -> BTreeMap<String, bool> {
        let mut features = self.render_features.clone();
        if self.depth_of_field.is_some() {
            features
                .entry(DEPTH_OF_FIELD_FEATURE.into())
                .or_insert(true);
        }
        if self.motion_blur.is_some() {
            features.entry(MOTION_BLUR_FEATURE.into()).or_insert(true);
        }
        if self.spatial_aa.is_some() {
            features.entry(SPATIAL_AA_FEATURE.into()).or_insert(true);
        }
        if self.screen_space_reflections.is_some() {
            features.entry(SSR_FEATURE.into()).or_insert(true);
        }
        if self.atmosphere.is_some() {
            features.entry(ATMOSPHERE_FEATURE.into()).or_insert(true);
            features
                .entry(ATMOSPHERE_AERIAL_FEATURE.into())
                .or_insert(true);
        }
        if self.fog.is_some() {
            features.entry(FOG_FEATURE.into()).or_insert(true);
        }
        if let Some(clouds) = &self.clouds {
            features.entry(CLOUDS_FEATURE.into()).or_insert(true);
            if clouds.shadow_strength > 0.0 {
                features.entry(CLOUD_SHADOWS_FEATURE.into()).or_insert(true);
            }
        }
        if !self.decals.is_empty() {
            features.entry(DECALS_FEATURE.into()).or_insert(true);
        }
        features
    }

    /// Checks the projection, lighting and effect settings.
    ///
    /// # Errors
    /// Returns `camera3d.invalid`, `camera3d.decals.too_many`,
    /// `camera3d.render_features.invalid`, or the error of the failing setting group,
    /// decal, lighting or frame generation.
    pub fn validate(&self) -> Result<()> {
        if let Some(settings) = self.depth_of_field {
            settings.validate()?;
        }
        if let Some(settings) = self.motion_blur {
            settings.validate()?;
        }
        if let Some(settings) = self.spatial_aa {
            settings.validate()?;
        }
        if let Some(settings) = self.screen_space_reflections {
            settings.validate()?;
        }
        if let Some(settings) = self.atmosphere {
            settings.validate()?;
        }
        if let Some(settings) = self.fog {
            settings.validate()?;
        }
        if let Some(settings) = self.clouds {
            settings.validate()?;
        }
        if let Some(weather) = self.weather {
            weather.validate()?;
        }
        if self.decals.len() > MAX_DECALS_3D {
            return Err(Error::new(
                "camera3d.decals.too_many",
                "A camera accepts at most 64 decals",
            ));
        }
        for decal in &self.decals {
            decal.validate()?;
        }
        self.lighting.validate()?;
        self.frame_generation.validate()?;
        if self.render_features.len() > MAX_RENDER_FEATURE_OVERRIDES
            || !self
                .render_features
                .keys()
                .all(|name| valid_render_feature_name(name))
        {
            return Err(Error::new(
                "camera3d.render_features.invalid",
                "render_features maps at most 64 feature names (1..=64 bytes of [a-z0-9._-]) to booleans",
            ));
        }
        let (size, near, far, perspective) = match self.projection {
            Projection3D::Perspective {
                fov_y_radians,
                near,
                far,
            } => (fov_y_radians, near, far, true),
            Projection3D::Orthographic { height, near, far } => (height, near, far, false),
        };
        if self.version != 1
            || ![size, near, far].iter().all(|v| v.is_finite())
            || size <= 0.0
            || near <= 0.0
            || far <= near
            || (perspective && size >= std::f32::consts::PI)
        {
            return Err(Error::new(
                "camera3d.invalid",
                "Camera requires version 1, finite positive projection and 0 < near < far",
            ));
        }
        Ok(())
    }
}
/// View-wide lighting of a camera. Lights are entities with
/// `DirectionalLight`, `PointLight`, `SpotLight` or `AreaLight` components
/// (see [`crate::lights`]).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SceneLighting {
    /// Ambient radiance added to lit materials, 0..1 (already exposed).
    pub ambient: f32,
    /// Linear factor from photometric light units to output: a 1 lux
    /// directional light on a white diffuse surface gives `exposure / pi`.
    /// Physically based scenes use `1 / (1.2 * 2^EV100)`, for example about
    /// 2.5e-5 for sunlight at EV100 15. Range 1e-8..=1000.
    pub exposure: f32,
    /// Optional catalog ID of an externally prepared indirect-lighting set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indirect: Option<String>,
}
impl Default for SceneLighting {
    fn default() -> Self {
        Self {
            ambient: 0.08,
            exposure: 1.0,
            indirect: None,
        }
    }
}
impl SceneLighting {
    /// Checks exposure and ambient.
    ///
    /// # Errors
    /// Returns `lighting.invalid` when a value is out of range.
    pub fn validate(&self) -> Result<()> {
        if !self.ambient.is_finite()
            || !(0.0..=1.0).contains(&self.ambient)
            || !self.exposure.is_finite()
            || !(1e-8..=1000.0).contains(&self.exposure)
            || self.indirect.as_ref().is_some_and(String::is_empty)
        {
            return Err(Error::new(
                "lighting.invalid",
                "Camera lighting requires ambient in 0..1, exposure in 1e-8..1000 and a nonempty optional indirect asset ID",
            ));
        }
        Ok(())
    }
}
