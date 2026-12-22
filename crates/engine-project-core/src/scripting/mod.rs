//! Document half of the scripting: authored components, declared host functions and checks.
#[doc(hidden)]
pub mod check;
#[doc(hidden)]
pub mod component;
#[doc(hidden)]
pub mod functions;

pub use check::{
    MAX_TEXT_SOURCE_BYTES, TEXT_SCRIPTING, TextReport, check_text_asset, check_text_source,
    text_limits, validate_scene,
};
pub use component::{
    FaultPolicy, MAX_OVERRIDES, SCRIPT_GRAPH, ScriptCapabilities, ScriptGraph, TEXT_SCRIPT,
    TextScript, descriptor, descriptors, text_descriptor,
};
pub use functions::{
    MAX_FUNCTIONS, MAX_FUNCTIONS_BYTES, ScriptFunctionDecl, builtin_signatures, parse_declarations,
    signature_table,
};
