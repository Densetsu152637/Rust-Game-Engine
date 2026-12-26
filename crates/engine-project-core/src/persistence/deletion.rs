use super::*;

const MARKER: &str = "json.deleting";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Step {
    Committed,
    PrimaryRemoved,
    BackupRemoved,
    MarkerRemoved,
}

impl PersistenceStore {
    /// Deletes a local slot and its backup. Returns false if both were already absent.
    /// A committed deletion resumes on the next access, including another delete.
    /// This does not notify save listeners or remove remote copies.
    ///
    /// # Errors
    /// Returns path, lock or I/O errors. After publication of the deletion marker,
    /// cleanup errors leave deletion committed. Retry to finish cleanup.
    pub fn delete_slot(&self, slot: &str) -> Result<bool> {
        self.delete_with(slot, |_| Ok(()))
    }

    fn delete_with(&self, slot: &str, checkpoint: impl Fn(Step) -> Result<()>) -> Result<bool> {
        let path = self.path("saves", slot)?;
        let _lock = Self::lock_slot(&path)?;
        let primary = exact_file(&path)?;
        let backup = exact_file(&path.with_extension("json.bak"))?;
        if !primary && !backup {
            return Ok(false);
        }

        // Nothing irreversible happens until this same-directory rename.
        let marker = path.with_extension(MARKER);
        atomic_replace(&marker, &record(&path)?, self.options.fail)?;
        checkpoint(Step::Committed)?;
        finish(&path, checkpoint)?;
        Ok(true)
    }

    pub(super) fn lock_slot(path: &Path) -> Result<File> {
        let lock = Self::lock(path)?;
        if pending(path)? {
            let marker = path.with_extension(MARKER);
            let expected = record(path)?;
            if !exact_file(&marker)? || read_bounded(&marker, expected.len() as u64)? != expected {
                return Err(Error::new(
                    "persistence.delete.invalid",
                    "Unrecognized slot deletion marker",
                ));
            }
            // The previous process may have stopped between rename and directory sync.
            sync_parent(path)?;
            finish(path, |_| Ok(()))?;
        }
        Ok(lock)
    }
}

pub(super) fn pending(path: &Path) -> Result<bool> {
    let marker = path.with_extension(MARKER);
    reject_link(&marker)?;
    Ok(marker.try_exists()?)
}

fn record(path: &Path) -> Result<Vec<u8>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::new("persistence.path.invalid", "Invalid save file name"))?;
    Ok(format!("delete-slot-v1 {name}\n").into_bytes())
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| Error::new("persistence.path.invalid", "Missing save directory"))
}

// A case-insensitive lookup can succeed even when the requested spelling is absent.
// Only unlink the actual directory entry, never a case alias or a special file.
fn exact_file(path: &Path) -> Result<bool> {
    reject_link(path)?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(meta) if meta.is_file() => {
            for entry in fs::read_dir(parent(path)?)? {
                if Some(entry?.file_name().as_os_str()) == path.file_name() {
                    return Ok(true);
                }
            }
        }
        Ok(_) => {}
    }
    Err(Error::new(
        "persistence.path.invalid",
        "Expected an exact regular save file",
    )
    .at(path, ""))
}

fn finish(path: &Path, checkpoint: impl Fn(Step) -> Result<()>) -> Result<()> {
    let backup = path.with_extension("json.bak");
    let marker = path.with_extension(MARKER);
    for (file, step) in [
        (path, Step::PrimaryRemoved),
        (backup.as_path(), Step::BackupRemoved),
        (marker.as_path(), Step::MarkerRemoved),
    ] {
        if exact_file(file)? {
            fs::remove_file(file)?;
            sync_parent(file)?;
            checkpoint(step)?;
        }
    }
    Ok(())
}

fn sync_parent(path: &Path) -> Result<()> {
    if cfg!(unix) {
        File::open(parent(path)?)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
