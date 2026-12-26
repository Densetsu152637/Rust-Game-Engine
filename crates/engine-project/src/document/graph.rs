use super::*;
use std::{fs, io::Write};
use tempfile::NamedTempFile;

impl SceneDocument {
    /// Save a named behavior tree and register it without changing scene edits or history.
    ///
    /// # Errors
    ///
    /// Rejects playback, invalid or duplicate names, manifest conflicts and I/O or
    /// validation failures. Reports rollback failures alongside the original error.
    pub fn create_behavior_tree(&mut self, name: &str) -> Result<()> {
        if self.playing {
            return Err(Error::new("graph.playing", "Stop play first"));
        }
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Error::new(
                "graph.name",
                "Use 1 to 128 letters (A-Z, a-z), digits, hyphens or underscores",
            ));
        }
        if self.project.assets.contains_key(name) {
            return Err(Error::new("graph.duplicate", "Asset name already in use"));
        }
        let manifest = &self.project.manifest;
        let before = read_bounded(manifest, MAX_FILE_BYTES)?;
        let expected = blake3::hash(&before);
        if self.files.and_then(|files| files.manifest) != Some(expected) {
            return Err(conflict());
        }
        let asset = Asset {
            id: name.to_owned(),
            path: format!("graph-{name}.json").into(),
            kind: "graph".into(),
        };
        let after = register(&before, &asset)?;
        publish(&self.project, &asset, expected, &after)?;
        self.project.assets.insert(asset.id.clone(), asset);
        if let Some(files) = &mut self.files {
            files.manifest = Some(blake3::hash(&after));
        }
        self.refused = None;
        Ok(())
    }
}

fn conflict() -> Error {
    Error::new("graph.conflict", "Manifest changed. Reload the project.")
}

fn register(before: &[u8], asset: &Asset) -> Result<Vec<u8>> {
    let mut manifest: serde_json::Value = serde_json::from_slice(before)?;
    manifest
        .get_mut("assets")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| Error::new("graph.catalog", "Expected an assets array"))?
        .push(serde_json::to_value(asset)?);
    Ok(serde_json::to_vec_pretty(&manifest)?)
}

fn publish(project: &Project, asset: &Asset, expected: blake3::Hash, after: &[u8]) -> Result<()> {
    let manifest = &project.manifest;
    let metadata = fs::symlink_metadata(manifest)?;
    if !metadata.is_file() || metadata.permissions().readonly() {
        return Err(Error::new("graph.manifest", "Manifest is not writable"));
    }
    let candidate = staged(&project.root, after)?;
    candidate
        .as_file()
        .set_permissions(metadata.permissions())?;
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "version": 1,
        "kind": "behavior_tree",
        "nodes": [
            {"id":"root","node_type":"root","position":[30,40]},
            {"id":"wait","node_type":"wait","params":{"seconds":1.0},"position":[250,40]}
        ],
        "edges": [{"from":{"node":"root","port":"child"},"to":{"node":"wait","port":"parent"}}]
    }))?;
    let path = project.root.join(&asset.path);
    staged(&project.root, &bytes)?
        .persist_noclobber(&path)
        .map_err(|e| e.error)?;
    // Validate with the actual project loader while the original manifest is still intact.
    let result = (|| -> Result<()> {
        Project::load(candidate.path())?;
        if file_hash(manifest) != Some(expected) {
            return Err(conflict());
        }
        candidate.persist(manifest).map_err(|e| e.error)?;
        Ok(())
    })();
    if let Err(error) = result {
        if file_hash(&path) != Some(blake3::hash(&bytes)) {
            return Err(Error::new(
                "graph.rollback",
                format!("{error}. Graph changed during registration, leaving it in place"),
            ));
        }
        fs::remove_file(path).map_err(|cleanup| {
            Error::new(
                "graph.rollback",
                format!("{error}. Cleanup failed: {cleanup}"),
            )
        })?;
        return Err(error);
    }
    Ok(())
}

fn staged(root: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(root)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}
