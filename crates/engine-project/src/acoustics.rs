//! Acoustic propagation and authored audio for the runtime.
//!
//! Authored components (`engine.AcousticEnvironment`, `AcousticMaterial`,
//! `AcousticGeometry`, `AcousticVolume`, `AcousticSource`, `AudioEmitter`,
//! `AudioListener`), world extraction from meshes, 2D colliders and volumes, the
//! lifecycle of the propagation service, `acoustics.*` events and status, and the
//! native hooks. See `docs/acoustics.md` and `docs/spatial-audio-design.md`.
use crate::Result;
use engine_project_core::acoustics::components;

mod air;
mod analysis;
mod collect;
mod occlusion;
mod service;
mod settings;
mod volumes;

pub use air::{air_np_per_m, iso9613_db_per_m};
pub use analysis::{
    MAX_CONTRIBUTORS, MAX_FINDINGS, MAX_QUERY_REFLECTIONS, MAX_QUERY_REVERB_RAYS,
    MAX_QUERY_SOURCES, QueryListener, QueryQuality, QueryRequest, QuerySource, SceneAcoustics,
    bake_scene, inspect_scene, load_scene, query_scene,
};
pub use collect::{
    BakeInclude, Collected, FootprintShape, FootprintSpec, InstanceSpec, MeshLookup, ProxySpec,
    VolumeGeometry, VolumeSpec, WorldBuild, build_world, collect, find_environment, to_document,
};
pub use engine_project_core::acoustics::descriptors::descriptors;
pub use engine_project_core::acoustics::{
    AcousticEnvironment, AcousticGeometry, AcousticMaterialSpec, AcousticSource, AcousticVolume,
    Air, AudioEmitter, AudioListener, Backend, EMITTER, ENVIRONMENT, EmitterAttenuation,
    EmitterBus, EmitterSpatial, EnclosureMode, FACES, GEOMETRY, GeometryMode, GeometrySettings,
    LISTENER, MATERIAL, MAX_BAKED_DOCUMENT_BYTES, Mobility, NAMES, Plane, Preset, Proxy2D, Quality,
    Renderer, Reverb, ReverbSource, SOURCE, Space, VOLUME, VolumeKind, VolumeShape,
    validate_component, validate_document, validate_scene,
};
pub use occlusion::{OCCLUDED_BELOW, Occlusion, VISIBLE_ABOVE};
pub use service::{
    AcousticControl, AcousticHooks, AcousticHost, AcousticOutputRate, AcousticUnits,
    EVENT_BACKEND_CHANGED, EVENT_FAILED, EVENT_OCCLUSION_CHANGED, EVENT_WORLD_REBUILT,
    MAX_EVENTS_PER_TICK, REBUILD_DEBOUNCE_S, set_bus_effect, set_param_hook, status, warnings,
};
pub(crate) use service::{shutdown, start, tick};
pub use settings::{mixer_environment, propagation_settings};
pub use volumes::{Room, RoomSet, rooms};

/// Register the native adapters of every component in this module.
///
/// # Errors
///
/// The errors of [`crate::register_component`], for example when a component is already
/// registered.
pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<AcousticEnvironment>(app, ENVIRONMENT, 1)?;
    crate::register_component::<AcousticMaterialSpec>(app, MATERIAL, 1)?;
    crate::register_component::<AcousticGeometry>(app, GEOMETRY, 1)?;
    crate::register_component::<AcousticVolume>(app, VOLUME, 1)?;
    crate::register_component::<AcousticSource>(app, SOURCE, 1)?;
    crate::register_component::<AudioEmitter>(app, EMITTER, 1)?;
    crate::register_component::<AudioListener>(app, LISTENER, 1)
}
