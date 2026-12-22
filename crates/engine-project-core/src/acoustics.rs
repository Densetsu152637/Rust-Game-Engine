//! Document half of the acoustics: authored components, descriptors and scene checks.
#[doc(hidden)]
pub mod audio_components;
#[doc(hidden)]
pub mod components;
#[doc(hidden)]
pub mod descriptors;
#[doc(hidden)]
pub mod document;

pub use audio_components::*;
pub use components::*;
pub use descriptors::descriptors;
pub use document::{MAX_BAKED_DOCUMENT_BYTES, validate_document, validate_scene};
