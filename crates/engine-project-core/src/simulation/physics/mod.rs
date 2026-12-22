//! Authored physics components, settings and descriptors.
#[doc(hidden)]
pub mod character;
#[doc(hidden)]
pub mod deformables;
#[doc(hidden)]
pub mod descriptors;
#[doc(hidden)]
pub mod destruction;
#[doc(hidden)]
pub mod joints;
#[doc(hidden)]
pub mod ragdoll;
#[doc(hidden)]
pub mod settings;
#[doc(hidden)]
pub mod types;
#[doc(hidden)]
pub mod vehicles;

#[doc(hidden)]
pub use settings::Resolved;
pub use settings::{
    FIXED_TIMESTEP_RANGE, Interpolation, MAX_DISABLED_PAIRS, MAX_FIXED_SUBSTEPS, MAX_MATERIALS,
    NamedMaterial, PhysicsSettings,
};
pub use types::*;
