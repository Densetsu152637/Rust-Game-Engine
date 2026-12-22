//! The whole bake of a scene, and the check of its state that writes nothing.
use super::clear::clear;
use super::collect::collect;
use super::error::LightmapToolError;
use super::publish::{lock, publish};
use super::state::{Snapshot, state};
use super::types::{
    BakeRecord, BakeState, CollectRequest, PublishOptions, Result, RunReport, RunRequest,
    ToolWarning,
};
use engine_lightmap::{BakeControl, LightmapError, bake, plan};
use engine_project::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Bakes the scene of `request` when its state asks for it, and publishes the result.
///
/// A [`BakeState::Fresh`] scene is baked only with [`RunRequest::force`]; otherwise the report
/// holds its record and nothing is written. The lock of the project is held from before the first
/// check until after the publish. Its file `.lightmap-bake.lock` stays; apart from it nothing is
/// written before the bake has ended.
///
/// [`BakeControl::cancel`] is read before every path and between the steps, the last time right
/// before the publish. A publish that has begun is not cancelled. So a cancelled run leaves the
/// project unchanged. Reading the scene and laying out the maps cannot be interrupted; their limits
/// bound them.
///
/// # Errors
/// - [`LightmapToolError::Supplied`]: the scene uses maps or bindings of another source and
///   `request` does not allow replacing them. This is found before the scene is read for the bake.
/// - [`LightmapToolError::Busy`]: another bake or clear of the project is running.
/// - [`LightmapToolError::Bake`] with [`LightmapError::Cancelled`]: the flag was set.
/// - The errors of [`preflight`](super::preflight), [`collect`](super::collect()),
///   [`plan`](engine_lightmap::plan()), [`bake`](engine_lightmap::bake()) and
///   [`publish`](super::publish()).
pub fn run(manifest: &Path, request: &RunRequest, control: &BakeControl<'_>) -> Result<RunReport> {
    request.collect.settings.validate()?;
    refuse_cancelled(control)?;
    let (manifest, root) = locate(manifest)?;
    let lock = lock(&root)?;
    let snapshot = Snapshot::read(&manifest, request.collect.scene.as_deref(), None)?;
    let supplied = snapshot.outputs()? == Some(BakeState::Supplied);
    if supplied && !request.replace_supplied {
        return Err(LightmapToolError::Supplied {
            asset: snapshot.camera_asset()?.unwrap_or("the scene").to_owned(),
        });
    }
    let record = snapshot.records.finished;
    let mut collected = collect(&manifest, &request.collect)?;
    refuse_cancelled(control)?;
    let state_before = state(&collected)?;
    let mut warnings = std::mem::take(&mut collected.warnings);
    if state_before == BakeState::Fresh && !request.force {
        return Ok(RunReport {
            state_before,
            baked: false,
            record,
            stats: None,
            cameras_set: Vec::new(),
            warnings,
        });
    }
    let plan = plan(
        &collected.input,
        &collected.settings,
        collected.texel_budget,
    )?;
    refuse_cancelled(control)?;
    let output = bake(&collected.input, &collected.settings, &plan, control)?;
    // The last chance: from here on the files of the project change.
    refuse_cancelled(control)?;
    let options = PublishOptions {
        replace_supplied: request.replace_supplied,
        ..PublishOptions::default()
    };
    let published = publish(&lock, &collected, &output, options)?;
    let baked = plan.warnings.into_iter().chain(output.warnings);
    warnings.extend(baked.map(ToolWarning::Bake));
    warnings.extend(published.warnings);
    Ok(RunReport {
        state_before,
        baked: true,
        record: Some(published.record),
        stats: Some(output.stats),
        cameras_set: collected.cameras_to_set,
        warnings,
    })
}

/// The state of the lightmaps of a scene.
#[derive(Clone, Debug)]
pub struct Inspection {
    /// The state for the settings of the request.
    pub state: BakeState,
    /// The record of the last finished bake, when there is one. Its content is untrusted.
    pub record: Option<BakeRecord>,
    /// Problems of the scene. Empty when the files alone decided the state, because the scene is
    /// not read then.
    pub warnings: Vec<ToolWarning>,
}

/// Finds the state of the scene of `request` without a lock and without writing anything.
///
/// The settings and the camera are inputs of a bake: with others than those of the last bake the
/// state is [`BakeState::Stale`]. While another process publishes, the state can be
/// [`BakeState::Incomplete`].
///
/// # Errors
/// The errors of [`preflight`](super::preflight), and those of [`collect`](super::collect()) when
/// the files do not decide the state.
pub fn inspect(manifest: &Path, request: &CollectRequest) -> Result<Inspection> {
    request.settings.validate()?;
    let snapshot = Snapshot::read(manifest, request.scene.as_deref(), None)?;
    let decided = snapshot.outputs()?;
    let record = snapshot.records.finished;
    if let Some(state) = decided {
        return Ok(Inspection {
            state,
            record,
            warnings: Vec::new(),
        });
    }
    let collected = collect(manifest, request)?;
    Ok(Inspection {
        state: state(&collected)?,
        record,
        warnings: collected.warnings,
    })
}

/// Takes the lock of the project and [clears](clear()) the bake of a scene.
pub(crate) fn clear_scene(
    manifest: &Path,
    scene: Option<&Path>,
    replace_supplied: bool,
) -> Result<Vec<ToolWarning>> {
    let (manifest, root) = locate(manifest)?;
    let lock = lock(&root)?;
    let options = PublishOptions {
        replace_supplied,
        ..PublishOptions::default()
    };
    clear(&lock, &manifest, scene, options)
}

/// The canonical manifest and the project root.
fn locate(manifest: &Path) -> Result<(PathBuf, PathBuf)> {
    let path = fs::canonicalize(manifest).map_err(|error| Error::from(error).at(manifest, ""))?;
    let root = path
        .parent()
        .ok_or_else(|| Error::new("project.path.invalid", "Manifest has no parent"))?
        .to_owned();
    Ok((path, root))
}

fn refuse_cancelled(control: &BakeControl<'_>) -> Result<()> {
    if control.cancel.load(Ordering::Acquire) {
        return Err(LightmapError::Cancelled.into());
    }
    Ok(())
}
