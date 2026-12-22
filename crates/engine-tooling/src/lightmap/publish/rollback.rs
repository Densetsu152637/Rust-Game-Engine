//! The undo list of a publish or a clear, and its injected faults.
use super::files::{MESH_LIMIT, hash, holds, is_file, read_file, remove_file, write_file};
use crate::lightmap::error::LightmapToolError;
use crate::lightmap::types::{FaultKind, PublishStep, Result};
use engine_project::Error;
use std::fs;
use std::path::{Path, PathBuf};

/// Why the steps stopped.
pub(crate) enum Failure {
    /// The changes must be undone.
    Error(LightmapToolError),
    /// An injected crash: nothing more may be touched.
    Crash(LightmapToolError),
}

impl From<LightmapToolError> for Failure {
    fn from(error: LightmapToolError) -> Self {
        Self::Error(error)
    }
}

impl Failure {
    /// The error itself, for steps that are not undone.
    pub(crate) fn into_error(self) -> LightmapToolError {
        match self {
            Self::Error(error) | Self::Crash(error) => error,
        }
    }
}

struct Undo {
    path: PathBuf,
    before: Option<Vec<u8>>,
    /// Hash of what the step wrote; `None` when it deleted the file.
    after: Option<String>,
}

/// The largest file that is ever read back to undo a step: a mesh of `unwrap_uv2`. The largest map,
/// 2048 x 2048 texels, has 48 MiB.
const UNDO_LIMIT: u64 = MESH_LIMIT;

impl Undo {
    /// Puts the old content back, unless another program changed the file after the step.
    fn restore(&self) -> Result<()> {
        if holds(&self.path, self.before.as_deref())? {
            return Ok(());
        }
        let found = read_file(&self.path, UNDO_LIMIT)?.map(|bytes| hash(&bytes));
        if found != self.after {
            return Err(LightmapToolError::Conflict {
                path: self.path.clone(),
            });
        }
        match &self.before {
            Some(before) => write_file(&self.path, before),
            None => remove_file(&self.path),
        }
    }
}

/// Collects what [`Self::roll_back`] needs while the steps run.
pub(crate) struct Transaction {
    fault: Option<(PublishStep, FaultKind)>,
    /// Directories that did not exist before.
    pub(crate) directories: Vec<PathBuf>,
    /// The pending record, which must outlive every other change.
    pending: Option<Undo>,
    undo: Vec<Undo>,
}

impl Transaction {
    pub(crate) fn new(fault: Option<(PublishStep, FaultKind)>) -> Self {
        Self {
            fault,
            directories: Vec::new(),
            pending: None,
            undo: Vec::new(),
        }
    }

    /// Marks the end of a step, where a test can inject a fault.
    pub(crate) fn reached(&self, step: PublishStep) -> std::result::Result<(), Failure> {
        let error = || Error::new("lightmap.fault", format!("Injected fault at {step:?}")).into();
        match self.fault {
            Some((at, FaultKind::Error)) if at == step => Err(Failure::Error(error())),
            Some((at, FaultKind::Crash)) if at == step => Err(Failure::Crash(error())),
            _ => Ok(()),
        }
    }

    /// Writes the pending record.
    pub(crate) fn write_pending(
        &mut self,
        path: &Path,
        before: Option<&[u8]>,
        after: &[u8],
    ) -> Result<()> {
        unchanged(path, before)?;
        self.pending = Some(Undo {
            path: path.to_owned(),
            before: before.map(<[u8]>::to_vec),
            after: Some(hash(after)),
        });
        write_file(path, after)
    }

    /// Replaces, creates or deletes a file that held `before`. `None` stands for no file.
    pub(crate) fn change(
        &mut self,
        path: &Path,
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> Result<()> {
        unchanged(path, before)?;
        if before == after {
            return Ok(());
        }
        self.undo.push(Undo {
            path: path.to_owned(),
            before: before.map(<[u8]>::to_vec),
            after: after.map(hash),
        });
        match after {
            Some(after) => write_file(path, after),
            None => remove_file(path),
        }
    }

    /// Writes a map that is missing or damaged. The undo deletes it when `undo` is set; the
    /// damaged content is not worth restoring.
    pub(crate) fn write_payload(&mut self, path: &Path, bytes: &[u8], undo: bool) -> Result<()> {
        if undo && !is_file(path)? {
            self.undo.push(Undo {
                path: path.to_owned(),
                before: None,
                after: Some(hash(bytes)),
            });
        }
        write_file(path, bytes)
    }

    /// Undoes every change, the last one first, and returns the error to report. It stops at the
    /// first change that cannot be undone: the earlier ones are what that change needs, such as
    /// the maps that a descriptor lists, so the project is left between two steps, where it
    /// loads. The pending record then stays, so that the next bake or clear repairs the rest.
    pub(crate) fn roll_back(self, error: LightmapToolError) -> LightmapToolError {
        let changes = self.undo.iter().rev();
        let undone = changes.chain(&self.pending).try_for_each(Undo::restore);
        if let Err(problem) = undone {
            return LightmapToolError::Restore {
                message: error.to_string(),
                restore: problem.to_string(),
            };
        }
        for directory in self.directories.iter().rev() {
            // Best effort: an empty directory does no harm.
            let _ = fs::remove_dir(directory);
        }
        error
    }
}

/// Another program can write a project file while the maps are written.
fn unchanged(path: &Path, expected: Option<&[u8]>) -> Result<()> {
    if holds(path, expected)? {
        return Ok(());
    }
    Err(LightmapToolError::Conflict {
        path: path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_undo_stops_at_a_file_that_another_program_wrote() {
        let directory = tempfile::tempdir().unwrap();
        let file = |name: &str| directory.path().join(name);
        for name in ["changed", "deleted", "last"] {
            fs::write(file(name), "old").unwrap();
        }
        let mut transaction = Transaction::new(None);
        transaction
            .write_pending(&file("pending"), None, b"pending")
            .unwrap();
        transaction
            .change(&file("changed"), Some(b"old"), Some(b"new"))
            .unwrap();
        transaction
            .change(&file("deleted"), Some(b"old"), None)
            .unwrap();
        transaction
            .change(&file("created"), None, Some(b"new"))
            .unwrap();
        transaction
            .change(&file("last"), Some(b"old"), Some(b"new"))
            .unwrap();
        fs::write(file("created"), "someone else").unwrap();
        let error = transaction.roll_back(LightmapToolError::NoCamera);
        assert_eq!(error.code(), "lightmap.restore");
        assert_eq!(fs::read(file("last")).unwrap(), b"old");
        assert_eq!(fs::read(file("created")).unwrap(), b"someone else");
        // The file that stays can need the changes before it, so they stay too.
        assert_eq!(fs::read(file("changed")).unwrap(), b"new");
        assert!(!file("deleted").exists());
        // Something is left to repair, so the pending record stays.
        assert!(file("pending").exists());
    }

    #[test]
    fn the_largest_mesh_can_be_undone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mesh");
        let mesh = vec![b' '; usize::try_from(MESH_LIMIT).unwrap()];
        let mut transaction = Transaction::new(None);
        transaction.change(&path, None, Some(&mesh)).unwrap();
        assert!(path.exists());
        let error = transaction.roll_back(LightmapToolError::NoCamera);
        assert_eq!(error.code(), LightmapToolError::NoCamera.code());
        assert!(!path.exists());
    }

    #[test]
    fn a_file_that_changed_since_it_was_read_is_not_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scene");
        fs::write(&path, "theirs").unwrap();
        let mut transaction = Transaction::new(None);
        let error = transaction
            .change(&path, Some(b"mine"), Some(b"new"))
            .unwrap_err();
        assert_eq!(error.code(), "lightmap.conflict");
        assert_eq!(
            transaction.roll_back(error).code(),
            "lightmap.conflict",
            "nothing was written, so nothing has to be undone"
        );
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
    }
}
