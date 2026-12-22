//! Document half of the gameplay abilities.
#[doc(hidden)]
pub mod component;
pub mod progression;

pub use component::{
    ABILITY_SYSTEM, ASSET_KIND, AbilitySystemComponent, GrantedAbility, InitialEffect,
    MAX_DOCUMENT_BYTES, descriptor, load_definitions, validate_scene,
};
