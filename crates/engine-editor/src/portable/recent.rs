//! The launcher's recent projects, kept in `editor/recent.json` under the per-user data
//! directory as a JSON array of canonical manifest paths, newest first.
//!
//! The file is untrusted input: its size and entry count are bounded, anything that does not
//! parse reads as an empty list, and an entry is only ever opened through the project loader.

use engine_core::Result;
use engine_project::persistence::{atomic_replace, user_data_base_directory};
use engine_project::schema::read_bounded;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 10;
const MAX_BYTES: usize = 64 * 1024;

/// The recent list and the file that holds it.
pub(super) struct RecentProjects {
    /// Absent when the platform has no data directory; the list then lives in memory only.
    file: Option<PathBuf>,
    entries: Vec<PathBuf>,
}

impl RecentProjects {
    /// The list of the current user.
    pub(super) fn for_user() -> Self {
        Self::load(
            user_data_base_directory()
                .ok()
                .map(|base| base.join("editor").join("recent.json")),
        )
    }

    /// The list stored at `file`, without the entries whose manifest is missing.
    pub(super) fn load(file: Option<PathBuf>) -> Self {
        let entries = file.as_deref().map(read).unwrap_or_default();
        Self { file, entries }
    }

    /// Manifest paths, newest first.
    pub(super) fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    /// Puts the canonical form of `manifest` first and writes the list.
    ///
    /// # Errors
    ///
    /// Returns the failure to resolve `manifest` or to write the list file.
    pub(super) fn record(&mut self, manifest: &Path) -> Result<()> {
        let manifest = fs::canonicalize(manifest)?;
        // Read again: another editor may have written since this one started.
        if let Some(file) = &self.file {
            self.entries = read(file);
        }
        self.entries.retain(|entry| *entry != manifest);
        self.entries.insert(0, manifest);
        self.entries.truncate(MAX_ENTRIES);
        let Some(file) = &self.file else {
            return Ok(());
        };
        // A path that is not UTF-8 cannot be stored in JSON and is left out.
        let mut stored: Vec<&str> = self.entries.iter().filter_map(|e| e.to_str()).collect();
        let mut bytes = serde_json::to_vec(&stored)?;
        while bytes.len() > MAX_BYTES && stored.pop().is_some() {
            bytes = serde_json::to_vec(&stored)?;
        }
        if let Some(directory) = file.parent() {
            fs::create_dir_all(directory)?;
        }
        atomic_replace(file, &bytes, None)?;
        Ok(())
    }
}

/// The usable entries of `file`. Only the first [`MAX_ENTRIES`] stored entries are examined,
/// which bounds the file system queries a hostile file can cause.
fn read(file: &Path) -> Vec<PathBuf> {
    let stored: Vec<String> = read_bounded(file, MAX_BYTES as u64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in stored.into_iter().take(MAX_ENTRIES).map(PathBuf::from) {
        if entry.is_absolute() && entry.is_file() && !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifests(directory: &Path, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|index| {
                let path = directory.join(format!("{index}.json"));
                fs::write(&path, "{}").unwrap();
                fs::canonicalize(path).unwrap()
            })
            .collect()
    }

    fn store(file: &Path, entries: &[PathBuf]) {
        let entries: Vec<&str> = entries.iter().map(|e| e.to_str().unwrap()).collect();
        fs::write(file, serde_json::to_vec(&entries).unwrap()).unwrap();
    }

    #[test]
    fn record_keeps_the_newest_ten_and_persists_them() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("editor").join("recent.json");
        let all = manifests(directory.path(), MAX_ENTRIES + 2);
        let mut recent = RecentProjects::load(Some(file.clone()));
        for manifest in &all {
            recent.record(manifest).unwrap();
        }
        let expected: Vec<PathBuf> = all.iter().rev().take(MAX_ENTRIES).cloned().collect();
        assert_eq!(recent.entries(), expected);
        assert_eq!(RecentProjects::load(Some(file)).entries(), expected);
    }

    #[test]
    fn record_moves_a_known_project_to_the_front_without_duplicating_it() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("recent.json");
        let all = manifests(directory.path(), 2);
        let mut recent = RecentProjects::load(Some(file));
        recent.record(&all[0]).unwrap();
        recent.record(&all[1]).unwrap();
        // A different spelling of the same file.
        recent
            .record(&directory.path().join(".").join("0.json"))
            .unwrap();
        assert_eq!(recent.entries(), [all[0].clone(), all[1].clone()]);
    }

    #[test]
    fn load_prunes_missing_relative_and_repeated_entries() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("recent.json");
        let kept = manifests(directory.path(), 1).remove(0);
        store(
            &file,
            &[
                directory.path().join("gone.json"),
                PathBuf::from("relative.json"),
                directory.path().to_path_buf(),
                kept.clone(),
                kept.clone(),
            ],
        );
        assert_eq!(RecentProjects::load(Some(file)).entries(), [kept]);
    }

    #[test]
    fn load_examines_only_the_first_ten_entries() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("recent.json");
        let all = manifests(directory.path(), MAX_ENTRIES + 3);
        store(&file, &all);
        assert_eq!(
            RecentProjects::load(Some(file)).entries(),
            &all[..MAX_ENTRIES]
        );
    }

    #[test]
    fn invalid_oversized_or_absent_files_read_as_empty() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("recent.json");
        assert!(
            RecentProjects::load(Some(file.clone()))
                .entries()
                .is_empty()
        );
        let manifest = manifests(directory.path(), 1).remove(0);
        let mut oversized = serde_json::to_vec(&[manifest.to_str().unwrap()]).unwrap();
        oversized.resize(MAX_BYTES + 1, b' ');
        for content in [
            &b"not json"[..],
            br#"{"projects":[]}"#,
            b"[1,2]",
            &oversized,
        ] {
            fs::write(&file, content).unwrap();
            assert!(
                RecentProjects::load(Some(file.clone()))
                    .entries()
                    .is_empty()
            );
        }
        let mut recent = RecentProjects::load(Some(file.clone()));
        recent.record(&manifest).unwrap();
        assert_eq!(RecentProjects::load(Some(file)).entries(), [manifest]);
    }
}
