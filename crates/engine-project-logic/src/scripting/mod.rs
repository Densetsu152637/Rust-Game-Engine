//! Scripting for the runtime: `script_graph` visual scripts and Rhai text scripts
//! on entities.
//!
//! * `engine.ScriptGraph` ([`ScriptGraph`]): runs a `script_graph` graph asset on
//!   an entity with explicit capabilities, a fuel budget and a fault policy.
//! * `engine.TextScript` ([`TextScript`]): the same for a `text_script` (`.rhai`)
//!   asset, behind the `text-scripting` feature; instances share the graph
//!   instances' per-tick fuel budget.
//! * The `scriptFunctions` project file ([`ScriptFunctionDecl`]) declares the host
//!   functions graphs may call; [`register_script_fn`] supplies the native
//!   implementations before the runtime starts. The built-in `engine.*` functions
//!   ([`builtin_signatures`]) stage their writes and commit them only when a run
//!   succeeds.
//! * `script.faulted` events and the `scripts` telemetry of the runtime snapshot.
//! * [`reload_asset`]: recompiles a graph or text asset with last-good semantics.
//!
//! The service runs immediately before the AI services in the tick (after event
//! dispatch and native scripts, before simulation), so a script sees this tick's
//! delivered events and its writes are visible to behavior trees and the physics
//! step. See `docs/scripting.md` and `docs/visual-scripting.md`.
use crate::Result;
use engine_core::EngineApp;
use engine_project_core::scripting::{check, component, functions};

mod builtins;
mod register;
mod runtime;
#[cfg_attr(not(feature = "text-scripting"), path = "text_off.rs")]
mod text;

pub use builtins::{MAX_EMITS_GLOBAL, MAX_EMITS_PER_INSTANCE};
pub use engine_project_core::scripting::{
    FaultPolicy, MAX_FUNCTIONS, MAX_FUNCTIONS_BYTES, MAX_OVERRIDES, MAX_TEXT_SOURCE_BYTES,
    SCRIPT_GRAPH, ScriptCapabilities, ScriptFunctionDecl, ScriptGraph, TEXT_SCRIPT, TEXT_SCRIPTING,
    TextReport, TextScript, builtin_signatures, check_text_asset, check_text_source, descriptor,
    descriptors, parse_declarations, signature_table, text_descriptor, text_limits, validate_scene,
};
pub use register::register_script_fn;
pub use runtime::{
    EVENT_FAULTED, FaultStatus, GLOBAL_FUEL_PER_TICK, InstanceStatus, MAX_INSTANCES,
    STATUS_MAX_INSTANCES, ScriptState, ScriptsStatus, prepare, reload_asset, shutdown, status,
    step,
};

/// Registers the component adapter and the service resources.
///
/// # Errors
/// `component.schema.invalid` when a component adapter cannot be registered (no project,
/// undeclared component, version mismatch or already registered), or the error of
/// registering a built-in host function (a programming error).
pub fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<ScriptGraph>(app, SCRIPT_GRAPH, 1)?;
    crate::register_component::<TextScript>(app, TEXT_SCRIPT, 1)?;
    app.world_mut().insert_resource(ScriptState::new()?);
    app.world_mut()
        .insert_resource(builtins::ScriptRun::default());
    Ok(())
}
