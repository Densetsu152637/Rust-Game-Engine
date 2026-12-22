//! The authored cloth, soft-body and fluid components.
#[doc(hidden)]
pub mod cloth;
#[doc(hidden)]
pub mod coupling;
#[doc(hidden)]
pub mod fluid;
#[doc(hidden)]
pub mod softbody;

pub use cloth::{Cloth, ClothAttachment, ClothEdge, ClothSource};
pub use fluid::{
    EmitterShape, FluidEmitter, FluidRegion, FluidVolume, MAX_FLUID_CAPACITY, RegionShape,
};
pub use softbody::{SoftBody, SoftBodySource};
