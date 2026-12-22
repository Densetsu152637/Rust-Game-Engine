//! Authored acoustic and audio components (`engine.Acoustic*`, `engine.Audio*`).
//!
//! Every type is `#[serde(default, deny_unknown_fields)]`, serialized without
//! nulls (the catalog schema subset has no nullable types, so an absent optional
//! property means "none"), and checked twice: by the declarative schema in
//! [`super::descriptors`] and by the typed `validate()` methods here. The audio
//! components live in [`super::audio_components`].
use super::audio_components::{AudioEmitter, AudioListener};
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use engine_acoustics::{BackendPreference, BandGains, MaterialPreset};
use engine_audio::acoustic::{ReverbRenderer, SpatialRenderer, VoiceAcoustics};
use serde::{Deserialize, Serialize};

/// Component name of [`AcousticEnvironment`].
pub const ENVIRONMENT: &str = "engine.AcousticEnvironment";
/// Component name of [`AcousticMaterialSpec`].
pub const MATERIAL: &str = "engine.AcousticMaterial";
/// Component name of [`AcousticGeometry`].
pub const GEOMETRY: &str = "engine.AcousticGeometry";
/// Component name of [`AcousticVolume`].
pub const VOLUME: &str = "engine.AcousticVolume";
/// Component name of [`AcousticSource`].
pub const SOURCE: &str = "engine.AcousticSource";
/// Component name of [`AudioEmitter`].
pub const EMITTER: &str = "engine.AudioEmitter";
/// Component name of [`AudioListener`].
pub const LISTENER: &str = "engine.AudioListener";
/// Every component name owned by this module.
pub const NAMES: [&str; 7] = [
    ENVIRONMENT,
    MATERIAL,
    GEOMETRY,
    VOLUME,
    SOURCE,
    EMITTER,
    LISTENER,
];

pub(super) fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}
fn component_invalid(name: &str, message: impl std::fmt::Display) -> Error {
    invalid("acoustics.component.invalid", format!("{name}: {message}"))
}
pub(super) fn finite_in(value: f32, low: f32, high: f32) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}
pub(super) fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}
fn bands_in_unit(values: &BandGains) -> bool {
    values.iter().all(|v| finite_in(*v, 0.0, 1.0))
}

/// Which acoustics compute backend the environment asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// Let the acoustics engine pick a backend.
    #[default]
    Auto,
    /// Trace on the CPU.
    Cpu,
    /// Trace in GPU compute shaders.
    GpuCompute,
    /// Trace with GPU ray queries.
    GpuRayQuery,
}
impl From<Backend> for BackendPreference {
    fn from(value: Backend) -> Self {
        match value {
            Backend::Auto => Self::Auto,
            Backend::Cpu => Self::Cpu,
            Backend::GpuCompute => Self::GpuCompute,
            Backend::GpuRayQuery => Self::GpuRayQuery,
        }
    }
}

/// Spatial output law. The project default is `binaural`.
/// Spatial output law. The project default is `binaural`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    /// Binaural rendering.
    #[default]
    Binaural,
    /// Plain stereo panning.
    Stereo,
}
impl From<Renderer> for SpatialRenderer {
    fn from(value: Renderer) -> Self {
        match value {
            Renderer::Binaural => Self::Binaural,
            Renderer::Stereo => Self::StereoPan,
        }
    }
}
/// How late reverberation is rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reverb {
    /// No reverb.
    Off,
    /// Parametric reverberator.
    #[default]
    Parametric,
    /// Convolution reverb.
    Convolution,
}
impl From<Reverb> for ReverbRenderer {
    fn from(value: Reverb) -> Self {
        match value {
            Reverb::Off => Self::Off,
            Reverb::Parametric => Self::Parametric,
            Reverb::Convolution => Self::Convolution,
        }
    }
}
/// Where the reverb parameters come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReverbSource {
    /// From the rays traced through the acoustic geometry.
    #[default]
    Traced,
    /// From the authored acoustic volumes.
    Volumes,
    /// No source of reverb parameters.
    Off,
}

/// Material preset names (the rows of `engine_acoustics::MaterialPreset`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// The engine's default material.
    #[default]
    Default,
    /// Concrete.
    Concrete,
    /// Brick.
    Brick,
    /// Plaster.
    Plaster,
    /// Wood.
    Wood,
    /// Glass.
    Glass,
    /// Metal.
    Metal,
    /// Carpet.
    Carpet,
    /// Curtain.
    Curtain,
    /// Grass.
    Grass,
    /// Water.
    Water,
    /// Absorbing surface.
    Absorber,
    /// Reflecting surface.
    Reflector,
}
impl Preset {
    /// The serialized names of the presets, in variant order.
    pub const NAMES: [&'static str; 13] = [
        "default",
        "concrete",
        "brick",
        "plaster",
        "wood",
        "glass",
        "metal",
        "carpet",
        "curtain",
        "grass",
        "water",
        "absorber",
        "reflector",
    ];
    /// The `engine_acoustics` preset of the same name.
    pub fn engine(self) -> MaterialPreset {
        match self {
            Self::Default => MaterialPreset::Default,
            Self::Concrete => MaterialPreset::Concrete,
            Self::Brick => MaterialPreset::Brick,
            Self::Plaster => MaterialPreset::Plaster,
            Self::Wood => MaterialPreset::Wood,
            Self::Glass => MaterialPreset::Glass,
            Self::Metal => MaterialPreset::Metal,
            Self::Carpet => MaterialPreset::Carpet,
            Self::Curtain => MaterialPreset::Curtain,
            Self::Grass => MaterialPreset::Grass,
            Self::Water => MaterialPreset::Water,
            Self::Absorber => MaterialPreset::Absorber,
            Self::Reflector => MaterialPreset::Reflector,
        }
    }
}

/// Air properties. Explicit `absorption_db_per_m` wins over the ISO 9613-1 estimate.
///
/// Band lists hold one value per octave band from 63 Hz to 8 kHz; a list of four
/// (the former 125 / 500 / 2000 / 8000 Hz layout) is still accepted and mapped by
/// the `engine_acoustics::bands` rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Air {
    /// `false` disables air absorption entirely (the former `air: null`).
    pub enabled: bool,
    /// Air temperature in degrees Celsius.
    pub temperature_c: f32,
    /// Relative humidity in percent.
    pub humidity_percent: f32,
    /// Explicit air absorption per band, in dB per metre; `None` uses the ISO 9613-1 estimate.
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "engine_acoustics::bands::serde_air_bands"
    )]
    pub absorption_db_per_m: Option<BandGains>,
}
impl Default for Air {
    fn default() -> Self {
        Self {
            enabled: true,
            temperature_c: 20.0,
            humidity_percent: 50.0,
            absorption_db_per_m: None,
        }
    }
}

/// Ray budgets and limits of the acoustic simulation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Quality {
    /// Occlusion rays per source.
    pub occlusion_rays: u16,
    /// Highest early-reflection order.
    pub reflection_order: u8,
    /// Largest number of reflections rendered.
    pub max_reflections: u8,
    /// Rays used to find early reflections.
    pub er_rays: u16,
    /// Rays used to estimate the reverb.
    pub reverb_rays: u32,
    /// Largest number of bounces per ray.
    pub max_bounces: u16,
    /// Length of the energy histogram, in seconds.
    pub histogram_length_s: f32,
    /// Width of one histogram bin, in milliseconds.
    pub histogram_bin_ms: f32,
    /// Time in milliseconds at which late reverb starts; less than the histogram length.
    pub late_start_ms: f32,
    /// Radius of the ray receiver, in metres.
    pub receiver_radius_m: f32,
    /// Time budget of an update, in milliseconds.
    pub time_budget_ms: f32,
    /// First-order edge diffraction of occluded direct paths.
    pub diffraction: bool,
    /// Largest diffraction detour in metres (0.1 to 100).
    pub diffraction_max_detour_m: f32,
}
impl Default for Quality {
    fn default() -> Self {
        Self {
            occlusion_rays: 16,
            reflection_order: 2,
            max_reflections: 8,
            er_rays: 256,
            reverb_rays: 4096,
            max_bounces: 64,
            histogram_length_s: 2.0,
            histogram_bin_ms: 1.0,
            late_start_ms: 80.0,
            receiver_radius_m: 1.0,
            time_budget_ms: 4.0,
            diffraction: true,
            diffraction_max_detour_m: 10.0,
        }
    }
}

/// Which scene geometry the acoustic world is built from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeometrySettings {
    /// Entities with `MeshRenderer` contribute their meshes.
    pub render_meshes: bool,
    /// Include collider-only, non-sensor 3D physics boxes as acoustic geometry.
    pub physics_bodies: bool,
    /// Baked `acoustics` asset used instead of live static collection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Material of geometry that names none.
    pub default_material: Preset,
    /// Instance mask applied to entities without `engine.AcousticGeometry`.
    pub mask: u8,
}
impl Default for GeometrySettings {
    fn default() -> Self {
        Self {
            render_meshes: true,
            physics_bodies: false,
            asset: None,
            default_material: Preset::Default,
            mask: 255,
        }
    }
}

/// Which plane a 2D world lies in, for the 3D acoustic proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plane {
    /// The 2D world is seen from the side.
    #[default]
    SideView,
    /// The 2D world is seen from above.
    TopDown,
}
/// How the proxy world is enclosed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnclosureMode {
    /// No enclosure.
    None,
    /// Chosen automatically.
    #[default]
    Auto,
    /// Enclose the rectangle given by [`Proxy2D::bounds`].
    Bounds,
}

/// The 2D to 3D proxy world (design record section 5.2b).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proxy2D {
    /// Which plane the 2D world lies in.
    pub plane: Plane,
    /// World units per acoustic metre; the only proportion knob.
    pub units_per_meter: f32,
    /// Depth of the proxy world, in metres.
    pub depth_m: f32,
    /// Close the proxy world along its depth axis.
    pub enclose_depth: bool,
    /// Wall height in metres.
    pub wall_height_m: f32,
    /// Listener height in metres, within the wall height.
    pub ear_height_m: f32,
    /// Add a floor.
    pub floor: bool,
    /// Add a ceiling.
    pub ceiling: bool,
    /// Treat the top as open sky.
    pub open_sky: bool,
    /// How the proxy world is enclosed.
    pub enclosure: EnclosureMode,
    /// Margin around the enclosure, in metres.
    pub margin_m: f32,
    /// `[min_x, min_y, max_x, max_y]` in world units when `enclosure` is `bounds`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[f32; 4]>,
    /// Build proxy geometry from 2D colliders.
    pub colliders: bool,
    /// Build proxy geometry from physics bodies.
    pub physics_bodies: bool,
    /// Material of the proxy geometry.
    pub material: Preset,
    /// Material of the floor.
    pub floor_material: Preset,
    /// Material of the ceiling.
    pub ceiling_material: Preset,
    /// Material of the sides.
    pub side_material: Preset,
}
impl Default for Proxy2D {
    fn default() -> Self {
        Self {
            plane: Plane::SideView,
            units_per_meter: 1.0,
            depth_m: 8.0,
            enclose_depth: true,
            wall_height_m: 3.0,
            ear_height_m: 1.6,
            floor: true,
            ceiling: true,
            open_sky: false,
            enclosure: EnclosureMode::Auto,
            margin_m: 0.0,
            bounds: None,
            colliders: true,
            physics_bodies: true,
            material: Preset::Default,
            floor_material: Preset::Wood,
            ceiling_material: Preset::Plaster,
            side_material: Preset::Plaster,
        }
    }
}

/// `engine.AcousticEnvironment`: at most one per scene; no Transform required.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticEnvironment {
    /// Whether acoustics run.
    pub enabled: bool,
    /// Requested compute backend.
    pub backend: Backend,
    /// Spatial output law.
    pub renderer: Renderer,
    /// Reverb renderer.
    pub reverb: Reverb,
    /// Where the reverb parameters come from.
    pub reverb_source: ReverbSource,
    /// Acoustic updates per second (1 to 120).
    pub update_hz: f32,
    /// Reverb updates per second (0.1 to 60).
    pub reverb_update_hz: f32,
    /// Speed of sound in metres per second (300 to 400).
    pub speed_of_sound: f32,
    /// Air absorption settings.
    pub air: Air,
    /// Ray budgets and limits.
    pub quality: Quality,
    /// Seed of the ray sampling.
    pub seed: u64,
    /// Which scene geometry is traced.
    pub geometry: GeometrySettings,
    /// Proxy settings that turn a 2D world into a 3D acoustic one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy2d: Option<Proxy2D>,
}
impl Default for AcousticEnvironment {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: Backend::Auto,
            renderer: Renderer::Binaural,
            reverb: Reverb::Parametric,
            reverb_source: ReverbSource::Traced,
            update_hz: 15.0,
            reverb_update_hz: 4.0,
            speed_of_sound: 343.0,
            air: Air::default(),
            quality: Quality::default(),
            seed: 1,
            geometry: GeometrySettings::default(),
            proxy2d: None,
        }
    }
}
impl AcousticEnvironment {
    /// Checks every range of the environment, its air, quality, geometry and proxy.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when a value is outside its range, the CPU backend
    /// asks for more than 65536 reverb rays, the geometry mask is zero or the 2D proxy settings are
    /// inconsistent.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(component_invalid(ENVIRONMENT, m));
        let q = &self.quality;
        if !finite_in(self.update_hz, 1.0, 120.0)
            || !finite_in(self.reverb_update_hz, 0.1, 60.0)
            || !finite_in(self.speed_of_sound, 300.0, 400.0)
        {
            return bad("update_hz 1-120, reverb_update_hz 0.1-60, speed_of_sound 300-400");
        }
        if !finite_in(self.air.temperature_c, -20.0, 50.0)
            || !finite_in(self.air.humidity_percent, 0.0, 100.0)
            || self
                .air
                .absorption_db_per_m
                .is_some_and(|a| a.iter().any(|v| !finite_in(*v, 0.0, 10.0)))
        {
            return bad("air: temperature -20..50 C, humidity 0-100 %, absorption 0-10 dB/m");
        }
        if q.occlusion_rays > 256
            || q.reflection_order > 3
            || usize::from(q.max_reflections) > engine_audio::acoustic::MAX_REFLECTION_TAPS
            || q.er_rays > 4096
            || !(64..=1_048_576).contains(&q.reverb_rays)
            || !(1..=256).contains(&q.max_bounces)
            || !finite_in(q.histogram_length_s, 0.1, 4.0)
            || !finite_in(q.histogram_bin_ms, 0.5, 10.0)
            || !finite_in(q.late_start_ms, 10.0, 500.0)
            || q.late_start_ms >= q.histogram_length_s * 1000.0
            || !finite_in(q.receiver_radius_m, 0.1, 10.0)
            || !finite_in(q.time_budget_ms, 0.5, 100.0)
            || !finite_in(q.diffraction_max_detour_m, 0.1, 100.0)
        {
            return bad("quality value outside its documented range");
        }
        if self.backend == Backend::Cpu && q.reverb_rays > 65_536 {
            return bad("quality.reverb_rays is at most 65536 for the cpu backend");
        }
        if self.geometry.mask == 0 {
            return bad("geometry.mask must be non-zero");
        }
        if let Some(p) = &self.proxy2d {
            p.validate()?;
        }
        Ok(())
    }
}
impl Proxy2D {
    fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(component_invalid(ENVIRONMENT, format!("proxy2d: {m}")));
        if !finite_in(self.units_per_meter, 0.001, 1000.0)
            || !finite_in(self.depth_m, 0.1, 1000.0)
            || !finite_in(self.wall_height_m, 0.1, 1000.0)
            || !finite_in(self.ear_height_m, 0.0, self.wall_height_m)
            || !finite_in(self.margin_m, 0.0, 1000.0)
        {
            return bad(
                "units_per_meter 0.001-1000, depth_m and wall_height_m 0.1-1000, ear_height_m within the wall height, margin_m 0-1000",
            );
        }
        match (self.enclosure, self.bounds) {
            (EnclosureMode::Bounds, Some(b))
                if b.iter().all(|v| v.is_finite() && v.abs() <= 1e6)
                    && b[0] < b[2]
                    && b[1] < b[3] => {}
            (EnclosureMode::Bounds, _) => {
                return bad(
                    "enclosure bounds needs finite bounds [min_x, min_y, max_x, max_y] with min < max",
                );
            }
            (_, Some(_)) => return bad("bounds is only valid with enclosure \"bounds\""),
            _ => {}
        }
        Ok(())
    }
}

/// `engine.AcousticMaterial`: a preset plus optional explicit overrides. Band
/// overrides accept the current octave bands or the former four-band layout
/// (mapped by the `engine_acoustics::bands` rule).
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticMaterialSpec {
    /// Preset supplying every value that is not overridden.
    pub preset: Preset,
    /// Absorption coefficient per band, overriding the preset.
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "engine_acoustics::bands::serde_bands::option"
    )]
    pub absorption: Option<BandGains>,
    /// Scattering coefficient, overriding the preset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scattering: Option<f32>,
    /// Transmission coefficient per band, overriding the preset.
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "engine_acoustics::bands::serde_bands::option"
    )]
    pub transmission: Option<BandGains>,
}
impl AcousticMaterialSpec {
    /// Range checks, plus `transmission <= absorption` when both are explicit.
    /// A transmission override against a preset's absorption is checked when the
    /// world is built, because preset rows live in `engine-acoustics`.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when a coefficient is outside `[0, 1]` or an explicit
    /// transmission exceeds the explicit absorption in a band.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(component_invalid(MATERIAL, m));
        if self.absorption.as_ref().is_some_and(|a| !bands_in_unit(a))
            || self
                .transmission
                .as_ref()
                .is_some_and(|a| !bands_in_unit(a))
            || self.scattering.is_some_and(|s| !finite_in(s, 0.0, 1.0))
        {
            return bad(
                "absorption, transmission and scattering are energy coefficients in [0, 1]",
            );
        }
        if let (Some(a), Some(t)) = (self.absorption, self.transmission)
            && a.iter().zip(&t).any(|(a, t)| t > a)
        {
            return bad("transmission must not exceed absorption in any band");
        }
        Ok(())
    }
    /// The material this component describes: the preset row with overrides applied.
    ///
    /// # Errors
    /// Returns the `engine_acoustics` error when the preset cannot be built or the material with
    /// the overrides applied fails validation.
    pub fn resolve(&self) -> engine_acoustics::Result<engine_acoustics::AcousticMaterial> {
        let mut material = engine_acoustics::AcousticMaterial::preset(self.preset.engine())?;
        if let Some(a) = self.absorption {
            material.absorption = a;
        }
        if let Some(s) = self.scattering {
            material.scattering = s;
        }
        if let Some(t) = self.transmission {
            material.transmission = t;
        }
        material.validate()?;
        Ok(material)
    }
}

/// How an entity's mesh takes part in the acoustic world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeometryMode {
    /// Geometry that does not move.
    #[default]
    Static,
    /// Geometry that moves.
    Dynamic,
    /// Left out of the acoustic world.
    Exclude,
}
/// `engine.AcousticGeometry`: per-entity control of mesh contribution.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticGeometry {
    /// Whether the mesh is static, dynamic or excluded.
    pub mode: GeometryMode,
    /// Simplified acoustic mesh asset replacing the render mesh.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<String>,
    /// Instance mask of the geometry; non-zero.
    pub mask: u8,
}
impl Default for AcousticGeometry {
    fn default() -> Self {
        Self {
            mode: GeometryMode::Static,
            mesh: None,
            mask: 1,
        }
    }
}
impl AcousticGeometry {
    /// Checks the mask and the mesh asset ID.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when the mask is zero or `mesh` is not a valid asset
    /// ID.
    pub fn validate(&self) -> Result<()> {
        if self.mask == 0 || self.mesh.as_deref().is_some_and(|m| !identifier(m)) {
            return Err(component_invalid(
                GEOMETRY,
                "mask must be non-zero and mesh a valid asset ID",
            ));
        }
        Ok(())
    }
}

/// Shape of an [`AcousticVolume`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeShape {
    /// An axis-aligned box of `half_extents`.
    #[default]
    Box,
    /// The mesh asset named by `mesh`.
    Mesh,
}
/// Whether a volume is filled or hollow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    /// A solid obstacle.
    Solid,
    /// A room shell.
    #[default]
    Room,
}
/// The space a volume is authored in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    /// The 3D world.
    #[default]
    World,
    /// The 2D world, mapped through the proxy.
    Proxy2d,
}
/// Whether a volume moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mobility {
    /// Does not move.
    #[default]
    Static,
    /// Moves.
    Dynamic,
}
impl From<Mobility> for engine_acoustics::Mobility {
    fn from(value: Mobility) -> Self {
        match value {
            Mobility::Static => Self::Static,
            Mobility::Dynamic => Self::Dynamic,
        }
    }
}
/// Face names for `open_faces`, in the bit order of `VolumeKind::Room`.
/// Face names for `open_faces`, in the bit order of `VolumeKind::Room`.
pub const FACES: [&str; 6] = ["-x", "+x", "-y", "+y", "-z", "+z"];

/// `engine.AcousticVolume`: an acoustic-only solid or room shell.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticVolume {
    /// Shape of the volume.
    pub shape: VolumeShape,
    /// Half size on each axis (0.001 to 100000).
    pub half_extents: [f32; 3],
    /// Mesh asset for `shape: "mesh"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<String>,
    /// Solid obstacle or room shell.
    pub kind: VolumeKind,
    /// Faces of a room left open, named as in [`FACES`].
    pub open_faces: Vec<String>,
    /// Space the volume is authored in.
    pub space: Space,
    /// Whether the volume moves.
    pub mobility: Mobility,
}
impl Default for AcousticVolume {
    fn default() -> Self {
        Self {
            shape: VolumeShape::Box,
            half_extents: [1.0; 3],
            mesh: None,
            kind: VolumeKind::Room,
            open_faces: vec![],
            space: Space::World,
            mobility: Mobility::Static,
        }
    }
}
impl AcousticVolume {
    /// Checks the extents, mesh reference, open faces and proxy restrictions.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when an extent is out of range, `mesh` does not match
    /// the shape, `open_faces` is invalid or on a solid volume, or a `proxy2d` volume is not a
    /// static solid box.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(component_invalid(VOLUME, m));
        if self
            .half_extents
            .iter()
            .any(|v| !finite_in(*v, 0.001, 100_000.0))
        {
            return bad("half_extents must be 0.001-100000");
        }
        if (self.shape == VolumeShape::Mesh) != self.mesh.is_some()
            || self.mesh.as_deref().is_some_and(|m| !identifier(m))
        {
            return bad("mesh is required exactly when shape is \"mesh\"");
        }
        if self.open_faces.len() > 6
            || self.open_faces.iter().any(|f| !FACES.contains(&f.as_str()))
            || (1..self.open_faces.len())
                .any(|i| self.open_faces[..i].contains(&self.open_faces[i]))
        {
            return bad("open_faces lists distinct faces from -x, +x, -y, +y, -z, +z");
        }
        if !self.open_faces.is_empty() && self.kind != VolumeKind::Room {
            return bad("open_faces applies to room volumes only");
        }
        if self.space == Space::Proxy2d
            && (self.shape != VolumeShape::Box
                || self.kind != VolumeKind::Solid
                || self.mobility != Mobility::Static)
        {
            return bad("proxy2d volumes are static solid boxes (a 2D footprint)");
        }
        Ok(())
    }
    /// `open_faces` as the bit mask of `engine_acoustics::VolumeKind::Room`.
    pub fn open_mask(&self) -> u8 {
        self.open_faces
            .iter()
            .filter_map(|f| FACES.iter().position(|n| n == f))
            .fold(0, |mask, bit| mask | 1 << bit)
    }
}

/// `engine.AcousticSource`: per-source acoustics for voices the entity owns.
/// It wins over native `PlayOptions.acoustics` while an enabled
/// `engine.AcousticEnvironment` exists.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AcousticSource {
    /// Whether the entity's voices are acoustically processed.
    pub enabled: bool,
    /// Apply occlusion.
    pub occlusion: bool,
    /// Apply early reflections.
    pub reflections: bool,
    /// Level sent to reverb (0 to 1).
    pub reverb_send: f32,
    /// Doppler scale (0 to 4).
    pub doppler: f32,
    /// Delay the sound by its travel time.
    pub propagation_delay: bool,
    /// Apply air absorption.
    pub air_absorption: bool,
    /// Source radius in metres (0 to 10).
    pub radius_m: f32,
    /// Priority among sources (0 to 1000).
    pub priority: f32,
    /// Marks an important source.
    pub hero: bool,
}
impl Default for AcousticSource {
    fn default() -> Self {
        Self {
            enabled: true,
            occlusion: true,
            reflections: true,
            reverb_send: 1.0,
            doppler: 1.0,
            propagation_delay: true,
            air_absorption: true,
            radius_m: 0.25,
            priority: 1.0,
            hero: false,
        }
    }
}
impl AcousticSource {
    /// Checks the numeric ranges.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when `reverb_send`, `doppler`, `radius_m` or
    /// `priority` is outside its range.
    pub fn validate(&self) -> Result<()> {
        if !finite_in(self.reverb_send, 0.0, 1.0)
            || !finite_in(self.doppler, 0.0, 4.0)
            || !finite_in(self.radius_m, 0.0, 10.0)
            || !finite_in(self.priority, 0.0, 1000.0)
        {
            return Err(component_invalid(
                SOURCE,
                "reverb_send 0-1, doppler 0-4, radius_m 0-10, priority 0-1000",
            ));
        }
        Ok(())
    }
    /// The mixer options this component dictates. `metres_per_unit` comes from the
    /// environment (`1` for 3D worlds in metres, `1 / units_per_meter` for a proxy).
    pub fn voice_acoustics(&self, metres_per_unit: f32) -> VoiceAcoustics {
        VoiceAcoustics {
            enabled: self.enabled,
            propagation_delay: self.propagation_delay,
            doppler: self.doppler,
            air_absorption: self.air_absorption,
            metres_per_unit,
            reverb_send: self.reverb_send,
            ..VoiceAcoustics::default()
        }
    }
}

/// Typed validation for the components of this module; other names pass.
///
/// # Errors
/// Returns `acoustics.component.invalid` when the data does not parse as the named component or
/// fails its `validate`.
pub fn validate_component(name: &str, data: &serde_json::Value) -> Result<()> {
    fn parse<T: serde::de::DeserializeOwned>(name: &str, data: &serde_json::Value) -> Result<T> {
        serde_json::from_value(data.clone()).map_err(|e| component_invalid(name, e))
    }
    match name {
        ENVIRONMENT => parse::<AcousticEnvironment>(name, data)?.validate(),
        MATERIAL => parse::<AcousticMaterialSpec>(name, data)?.validate(),
        GEOMETRY => parse::<AcousticGeometry>(name, data)?.validate(),
        VOLUME => parse::<AcousticVolume>(name, data)?.validate(),
        SOURCE => parse::<AcousticSource>(name, data)?.validate(),
        EMITTER => parse::<AudioEmitter>(name, data)?.validate(),
        LISTENER => parse::<AudioListener>(name, data).map(|_| ()),
        _ => Ok(()),
    }
}
