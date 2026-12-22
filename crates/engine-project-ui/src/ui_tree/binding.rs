//! Data binding: a JSON-like `UiDataContext` resource, authored `UiBinding`s
//! that connect widget properties to paths in it, change detection, a format
//! template language and the `UiStringResolver` seam for message keys.
//!
//! Submodules: `context` (the data context), `template` (the format language
//! and item texts), `widget` (property evaluation and read-back) and `state`
//! (change detection and the two passes).
use serde_json::Value;
use std::collections::BTreeMap;

pub use engine_project_core::ui_tree::binding::{
    MAX_BIND_ARGS, MAX_BIND_FORMAT, MAX_BIND_PATH, MAX_BIND_SEGMENTS, MAX_DATA_BYTES,
    MAX_DATA_DEPTH, MAX_DATA_ITEMS, MAX_DATA_STRING, MAX_UI_BINDINGS, UiBindMode, UiBindProperty,
    UiBinding, UiData, UiItemTextSource, UiItemTexts, UiPathSegment, parse_path,
};

mod context;
mod state;
mod template;
mod widget;

pub use context::UiDataContext;
pub use state::{UiBindingState, UiBindingStats};

/// Message-key resolution seam. A localization layer implements this and
/// installs it with [`UiBindingState::set_resolver`]; bindings with a
/// `message` key then show the resolver's text, falling back to their
/// `format` or value when it returns `None`.
pub trait UiStringResolver: Send + Sync {
    /// Resolve message `key` with named `args` (values read from the data
    /// context at the binding's `args` paths).
    fn resolve(&self, key: &str, args: &BTreeMap<String, Value>) -> Option<String>;
}
