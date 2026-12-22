//! Authored data bindings and what a bound value does to a node.
#[doc(hidden)]
pub mod component;
mod value;

pub use component::{
    MAX_BIND_ARGS, MAX_BIND_FORMAT, MAX_BIND_PATH, MAX_BIND_SEGMENTS, MAX_DATA_BYTES,
    MAX_DATA_DEPTH, MAX_DATA_ITEMS, MAX_DATA_STRING, MAX_UI_BINDINGS, UiBindMode, UiBindProperty,
    UiBinding, UiData, UiPathSegment, parse_path,
};
#[doc(hidden)]
pub use value::apply_value;
pub use value::{UiItemTextSource, UiItemTexts};
