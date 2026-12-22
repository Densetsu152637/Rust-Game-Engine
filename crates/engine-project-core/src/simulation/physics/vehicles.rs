//! The authored `engine.Vehicle3D` component.
#[doc(hidden)]
pub mod component;

pub use component::{
    AntiRollSettings, CastKind, CurveSettings, DifferentialKind, DifferentialSettings,
    EngineSettings, GearMode, GearboxSettings, InputMapping, SteeringSettings, TyreSettings,
    Vehicle3D, WheelSettings,
};
