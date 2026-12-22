//! `engine editor`: open the editor on a project manifest, or its launcher without one.

use super::Outcome;
use super::errors::usage;
use super::options::options;
use crate::boundary::IntoAnyhow;
use anyhow::Result;
use serde_json::json;
use std::ffi::OsString;
use std::path::Path;

pub(super) fn editor(arguments: &[OsString]) -> Result<Outcome> {
    let (args, _) = options(arguments, &[])?;
    if args.len() > 1 {
        return Err(usage("Usage: engine editor [<manifest>]"));
    }
    let host = Box::new(crate::play_host::NativePlayHost::new());
    match args.first() {
        Some(manifest) => engine_editor::run(Path::new(manifest), host),
        None => engine_editor::run_launcher(host),
    }
    .map_err(IntoAnyhow::into_anyhow)?;
    Ok(Outcome::Json(json!({"closed": true})))
}
