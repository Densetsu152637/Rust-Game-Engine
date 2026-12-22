//! Registration of native implementations of declared host functions.
use super::runtime::ScriptState;
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use engine_script::{FnSig, NativeFn, ScriptError};

/// Registers the native implementation of a declared game function. Call from the
/// game's `configure` before the runtime starts.
///
/// `Runtime::start` fails with `script.function.unregistered` for a declared
/// function without an implementation and with `script.function.signature` when
/// the registered signature differs from the declaration.
///
/// # Errors
/// `script.unavailable` for an `app` that is not a project runtime,
/// `script.function.invalid` (bad name, signature or reserved namespace) and
/// `script.function.duplicate`.
pub fn register_script_fn(
    app: &mut EngineApp,
    name: &str,
    sig: FnSig,
    function: NativeFn<World>,
) -> Result<()> {
    let mut state = app
        .world_mut()
        .get_resource_mut::<ScriptState>()
        .ok_or_else(|| {
            Error::new(
                "script.unavailable",
                "register_script_fn needs a project runtime",
            )
        })?;
    state
        .registry
        .register(name, sig, function)
        .map(|_| ())
        .map_err(|e: ScriptError| Error::new(e.code, e.message))
}
