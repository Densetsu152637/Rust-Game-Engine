//! The project lock and the transactional publish.
use super::error::LightmapToolError;
use super::state::{PENDING_FILE, Snapshot, Source};
use super::types::{CollectedScene, PublishOptions, PublishReport, PublishStep, Result};
use engine_lightmap::{BakeOutput, LightmapError};
use engine_project::{Error, Scene};
use files::DOCUMENT_LIMIT;
use json::Edits;
use plan::Plan;
use rollback::{Failure, Transaction};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) mod files;
pub(super) mod json;
pub(super) mod plan;
pub(super) mod rollback;

/// Exclusive project lock, held from before `collect` until after `publish`. Dropping it frees
/// the project.
pub struct BakeLock {
    file: fs::File,
    root: PathBuf,
}

impl BakeLock {
    /// A lock of another project protects nothing.
    pub(super) fn covers(&self, root: &Path) -> Result<()> {
        if self.root == root {
            return Ok(());
        }
        let message = "The lightmap lock belongs to another project";
        Err(Error::new("lightmap.lock", message).at(root, "").into())
    }
}

impl Drop for BakeLock {
    fn drop(&mut self) {
        // Closing the file frees the lock too, but Windows may do that later.
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// Takes the lock of the project at `root`. The file `.lightmap-bake.lock` stays there.
///
/// # Errors
/// Returns [`LightmapToolError::Busy`] while another process or handle holds the lock, and
/// [`LightmapToolError::Project`] when `root` cannot be resolved or the lock file is a link or
/// cannot be opened.
pub fn lock(root: &Path) -> Result<BakeLock> {
    let io_error = |error: std::io::Error| Error::from(error).at(root, "");
    let root = fs::canonicalize(root).map_err(io_error)?;
    let path = root.join(".lightmap-bake.lock");
    files::is_file(&path)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(io_error)?;
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(BakeLock { file, root }),
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            Err(LightmapToolError::Busy)
        }
        Err(error) => Err(io_error(error).into()),
    }
}

/// Writes `output` into the project: maps, descriptor, manifest, scene and record.
///
/// All cameras of the scene that name no asset are pointed at the target. Bindings that are not
/// part of the new bake are removed, because the maps they name are replaced.
///
/// An error before the record is written undoes every change. After that the bake is valid: an
/// error then leaves the pending record, and the next bake finishes the cleanup. An old map that
/// cannot be deleted is only a warning.
///
/// # Errors
/// - [`LightmapToolError::Conflict`]: a source file changed since `collected` was made.
/// - [`LightmapToolError::Supplied`]: the scene uses maps or bindings of another source and
///   `options` does not allow replacing them.
/// - [`LightmapToolError::CameraConflict`] and [`LightmapToolError::NoCamera`]: the cameras name
///   another asset, or there are none.
/// - [`LightmapToolError::Record`]: a record is damaged, eight bakes in a row were interrupted,
///   the last bake wrote another asset that still exists, or a file stands where the new
///   descriptor belongs.
/// - [`LightmapToolError::Bake`]: `output` does not fit the scene or the limits.
/// - [`LightmapToolError::Project`]: a file cannot be read or written, or `lock` belongs to
///   another project.
/// - [`LightmapToolError::Restore`]: a change could not be undone.
pub fn publish(
    lock: &BakeLock,
    collected: &CollectedScene,
    output: &BakeOutput,
    options: PublishOptions,
) -> Result<PublishReport> {
    let manifest = &collected.manifest.path;
    let snapshot = Snapshot::read(manifest, Some(&collected.scene.path), Some(collected))?;
    lock.covers(&snapshot.site.root)?;
    let plan = Plan::new(&snapshot, collected, output, options.replace_supplied)?;
    let mut transaction = Transaction::new(options.fault);
    match plan.write(&snapshot, output, &mut transaction) {
        Ok(()) => {}
        Err(Failure::Crash(error)) => return Err(error),
        Err(Failure::Error(error)) => return Err(transaction.roll_back(error)),
    }
    // From here on the new bake is complete and stays.
    let listed = snapshot.records.all().flat_map(|record| &record.payloads);
    let warnings = files::delete_payloads(&snapshot.site, listed, &plan.kept_files(&snapshot))?;
    let reached = |step| transaction.reached(step).map_err(Failure::into_error);
    reached(PublishStep::Delete)?;
    if let Some(path) = snapshot.site.file(PENDING_FILE)? {
        files::remove_file(&path)?;
    }
    reached(PublishStep::Finish)?;
    Ok(PublishReport {
        record: plan.record,
        warnings,
    })
}

/// One project file before and after.
pub(super) struct Change {
    pub(super) path: PathBuf,
    pub(super) before: Option<Vec<u8>>,
    pub(super) after: Option<Vec<u8>>,
}

impl Change {
    /// A new text for a file that was read, after checking its size.
    pub(super) fn edit(path: &Path, before: &[u8], after: String, limit: u64) -> Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            before: Some(before.to_vec()),
            after: Some(limited(after, limit)?),
        })
    }

    pub(super) fn write(&self, transaction: &mut Transaction) -> Result<()> {
        transaction.change(&self.path, self.before.as_deref(), self.after.as_deref())
    }
}

/// The loader refuses larger files, so writing one would break the project.
fn limited(text: String, limit: u64) -> Result<Vec<u8>> {
    if text.len() as u64 > limit {
        return Err(LightmapError::Limit {
            what: "bytes of a project file or bake record",
            value: text.len() as u64,
            max: limit,
        }
        .into());
    }
    Ok(text.into_bytes())
}

pub(super) fn record_text(record: &impl Serialize, limit: u64) -> Result<Vec<u8>> {
    let mut text = serde_json::to_string_pretty(record).map_err(Error::from)?;
    text.push('\n');
    limited(text, limit)
}

/// The new scene text, after checking that the scene still loads.
pub(super) fn edited_scene(scene: &Source, edits: Edits<'_>) -> Result<Change> {
    let text = edits.apply()?;
    let candidate: Scene = serde_json::from_str(&text).map_err(Error::from)?;
    candidate.validate()?;
    Change::edit(&scene.path, scene.bytes(), text, DOCUMENT_LIMIT)
}
