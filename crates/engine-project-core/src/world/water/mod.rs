//! The authored water components.
#[doc(hidden)]
pub mod component;

pub use component::{
    BUOYANCY, BuoyancyComponent, MAX_BUOYANCY_POINTS, WATER_BODY, WaterBodyComponent, WaterKind,
    WaterRenderMode, WaterShoreline, WaveModel, WaveSettings, component_descriptors,
    validate_scene,
};
