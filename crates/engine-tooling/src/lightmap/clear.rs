//! Removes a bake.
use super::error::LightmapToolError;
use super::publish::files::{self, DESCRIPTOR_LIMIT, DOCUMENT_LIMIT, PENDING_LIMIT};
use super::publish::json::{self, Edits, MapEntry, binding_key, map_index};
use super::publish::plan::{check_created, recorded_prior};
use super::publish::rollback::{Failure, Transaction};
use super::publish::usage;
use super::publish::{BakeLock, Change, edited_scene, record_text};
use super::state::{
    Known, MAX_ABANDONED, PENDING_FILE, RECORD_FILE, Snapshot, prior_maps, record_error,
};
use super::types::{BakeRecord, PendingRecord, PublishOptions, PublishStep, Result, ToolWarning};
use engine_project::{Error, confined_file, schema::read_bounded};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Restores what the scene had before its first bake and deletes the maps. The startup scene is
/// cleared when `scene` is absent. A scene without a record and without lightmaps stays as it is.
///
/// It works on the JSON files alone, so maps may be missing. Cameras that were pointed at another
/// asset since the bake keep it. An error before the first map is deleted undoes every change;
/// after that the pending record stays, and the next clear finishes the work.
///
/// # Errors
/// - [`LightmapToolError::Supplied`]: the scene or its asset uses maps or bindings that no record
///   lists, and there is no record or `options` does not allow replacing them.
/// - [`LightmapToolError::Record`]: a record is damaged, or names an asset or former maps that
///   cannot be removed or restored safely, such as those of an asset that is not declared any more.
///   Also when another asset, such as a copy of the baked one or the baked one under a new ID, uses
///   a file that would be deleted.
/// - [`LightmapToolError::CameraConflict`]: there is no record, and the cameras name different
///   assets.
/// - [`LightmapToolError::Conflict`]: a file changed meanwhile.
/// - [`LightmapToolError::Project`]: a file cannot be read or written, another scene uses the
///   asset that would be removed, or `lock` belongs to another project.
/// - [`LightmapToolError::Restore`]: a change could not be undone.
pub fn clear(
    lock: &BakeLock,
    manifest: &Path,
    scene: Option<&Path>,
    options: PublishOptions,
) -> Result<Vec<ToolWarning>> {
    let snapshot = Snapshot::read(manifest, scene, None)?;
    lock.covers(&snapshot.site.root)?;
    if snapshot.records.all().next().is_none() && snapshot.records.pending.is_none() {
        return nothing_to_clear(&snapshot);
    }
    let plan = Plan::new(&snapshot, options.replace_supplied)?;
    let mut transaction = Transaction::new(options.fault);
    match plan.write(&snapshot, &mut transaction) {
        Ok(()) => {}
        Err(Failure::Crash(error)) => return Err(error),
        Err(Failure::Error(error)) => return Err(transaction.roll_back(error)),
    }
    finish(&snapshot, &plan, &transaction)
}

/// Without a record nobody knows what to restore.
fn nothing_to_clear(snapshot: &Snapshot) -> Result<Vec<ToolWarning>> {
    let asset = snapshot.camera_asset()?;
    let maps = match asset {
        Some(asset) => snapshot.descriptor(asset)?.descriptor.maps,
        None => Vec::new(),
    };
    if maps.is_empty() && snapshot.entities.iter().all(|e| e.binding.is_none()) {
        return Ok(Vec::new());
    }
    Err(LightmapToolError::Supplied {
        asset: asset.unwrap_or("the scene").to_owned(),
    })
}

/// Deletes the maps and the records, the pending record last. Nothing refers to the maps any more.
fn finish(snapshot: &Snapshot, plan: &Plan, transaction: &Transaction) -> Result<Vec<ToolWarning>> {
    let reached = |step| transaction.reached(step).map_err(Failure::into_error);
    let site = &snapshot.site;
    let listed = snapshot.records.all().flat_map(|record| &record.payloads);
    let warnings = files::delete_payloads(site, listed, &plan.kept)?;
    reached(PublishStep::Delete)?;
    for (file, step) in [
        (RECORD_FILE, PublishStep::Record),
        (PENDING_FILE, PublishStep::Finish),
    ] {
        if let Some(path) = site.file(file)? {
            files::remove_file(&path)?;
        }
        reached(step)?;
    }
    site.remove_empty_directories();
    Ok(warnings)
}

/// Everything that a clear writes, decided before the first write.
struct Plan {
    pending_text: Vec<u8>,
    /// Without the bindings that have no map until the descriptors are restored.
    scene: Change,
    /// With all bindings.
    bindings: Change,
    manifest: Option<Change>,
    descriptors: Vec<Change>,
    /// Maps in the directory of the scene that the restored descriptors use.
    kept: BTreeSet<String>,
}

impl Plan {
    fn new(snapshot: &Snapshot, replace_supplied: bool) -> Result<Self> {
        let known = Known::new(&snapshot.site, snapshot.records.all());
        let unknown = snapshot.entities.iter().find(|e| !known.bound(e));
        if let Some(entity) = unknown.filter(|_| !replace_supplied) {
            return Err(LightmapToolError::Supplied {
                asset: format!("entity {}", entity.id),
            });
        }
        let scene = restored_scene(snapshot, current_maps(snapshot)?)?;
        let mut bindings = restored_scene(snapshot, usize::MAX)?;
        bindings.before.clone_from(&scene.after);
        let mut plan = Self {
            pending_text: pending_text(snapshot)?,
            scene,
            bindings,
            manifest: None,
            descriptors: Vec::new(),
            kept: BTreeSet::new(),
        };
        let mut done = BTreeSet::new();
        for record in snapshot.records.all() {
            if !done.insert(record.asset.as_str()) {
                continue;
            }
            if is_created(snapshot, &record.asset) {
                plan.remove_created(snapshot, &record.asset)?;
            } else if snapshot.declares(&record.asset) {
                plan.restore(snapshot, &record.asset, &known, replace_supplied)?;
            }
        }
        let rewritten = plan.descriptors.iter().filter(|d| d.after.is_some());
        let rewritten: Vec<PathBuf> = rewritten.map(|d| d.path.clone()).collect();
        let removes_created = snapshot.records.all().any(|record| record.created_asset);
        usage::refuse_shared_files(snapshot, &plan.kept, removes_created, &rewritten)?;
        usage::refuse_lost_maps(snapshot)?;
        Ok(plan)
    }

    /// Takes the asset out of the project, if it holds nothing but the maps of the bake.
    fn remove_created(&mut self, snapshot: &Snapshot, asset: &str) -> Result<()> {
        let site = &snapshot.site;
        let mut declared = snapshot
            .assets
            .iter()
            .enumerate()
            .filter(|(_, declared)| declared.id == asset);
        if let Some((index, found)) = declared.next() {
            let own =
                found.kind == "indirect" && found.path.to_str() == Some(site.descriptor().as_str());
            if !own || declared.next().is_some() {
                let message = format!("the asset {asset} is not the one that the bake created");
                return Err(record_error(site, RECORD_FILE, message));
            }
            refuse_other_users(snapshot, asset)?;
            let manifest = &snapshot.manifest;
            let text = json::remove_asset(&manifest.document, index)?;
            let change = Change::edit(&manifest.path, manifest.bytes(), text, DOCUMENT_LIMIT)?;
            self.manifest = Some(change);
        }
        if let Some(found) = snapshot.created_descriptor()? {
            check_created(snapshot, &found.descriptor)?;
            self.descriptors.push(Change {
                path: found.path,
                before: Some(found.descriptor.document.text().as_bytes().to_vec()),
                after: None,
            });
        }
        Ok(())
    }

    /// Puts the former `lightmaps` back into an asset that the bake did not create.
    fn restore(
        &mut self,
        snapshot: &Snapshot,
        asset: &str,
        known: &Known,
        replace_supplied: bool,
    ) -> Result<()> {
        let found = snapshot.descriptor(asset)?;
        let current = &found.descriptor;
        if !replace_supplied && !current.maps.iter().all(|map| known.map(map)) {
            return Err(LightmapToolError::Supplied {
                asset: asset.to_owned(),
            });
        }
        // Two asset IDs can name one file. The older record saw its original state.
        if self.descriptors.iter().any(|d| d.path == found.path) {
            return Ok(());
        }
        let lightmaps = recorded_prior(snapshot, asset).lightmaps;
        let maps = prior_maps(lightmaps.as_ref()).unwrap_or_default();
        if maps != current.maps {
            check_restorable(snapshot, asset, &maps, current.has_probes)?;
        }
        let shared = usage::files_of(snapshot, lightmaps.as_ref());
        self.kept.extend(shared);
        let text = current.with_lightmaps(lightmaps.as_ref())?;
        let before = current.document.text().as_bytes();
        self.descriptors
            .push(Change::edit(&found.path, before, text, DESCRIPTOR_LIMIT)?);
        Ok(())
    }

    /// Scene, manifest, descriptors, bindings: no baked binding outlives its map, nothing names an
    /// asset that is gone, and a supplied binding without a map comes back after its descriptor.
    fn write(
        &self,
        snapshot: &Snapshot,
        transaction: &mut Transaction,
    ) -> std::result::Result<(), Failure> {
        let directory = snapshot
            .site
            .create_directory(&mut transaction.directories)?;
        transaction.write_pending(
            &directory.join(PENDING_FILE),
            snapshot.records.pending_bytes.as_deref(),
            &self.pending_text,
        )?;
        transaction.reached(PublishStep::Pending)?;
        self.scene.write(transaction)?;
        transaction.reached(PublishStep::Scene)?;
        if let Some(manifest) = &self.manifest {
            manifest.write(transaction)?;
        }
        transaction.reached(PublishStep::Manifest)?;
        for descriptor in &self.descriptors {
            descriptor.write(transaction)?;
        }
        transaction.reached(PublishStep::Descriptor)?;
        self.bindings.write(transaction)?;
        transaction.reached(PublishStep::Bindings)
    }
}

fn is_created(snapshot: &Snapshot, asset: &str) -> bool {
    let mut records = snapshot.records.all();
    records.any(|record| record.created_asset && record.asset == asset)
}

/// The record of a clear: what it removes, and no new bake.
fn pending_text(snapshot: &Snapshot) -> Result<Vec<u8>> {
    let (old, abandoned) = snapshot.records.history();
    let mut pending = PendingRecord {
        old,
        abandoned,
        new: None,
    };
    if pending.abandoned.len() <= MAX_ABANDONED
        && let Ok(text) = record_text(&pending, PENDING_LIMIT)
    {
        return Ok(text);
    }
    // Another `bake.json` than the recorded ones may be too much. A clear can leave it out, because
    // the file itself stays until the maps are deleted.
    let interrupted = snapshot.records.pending.as_ref();
    let count = interrupted.map_or(0, |p| p.abandoned.len() + usize::from(p.new.is_some()));
    pending.abandoned.truncate(count);
    record_text(&pending, PENDING_LIMIT)
}

/// How many maps every asset that is restored has now. A created asset loses its maps.
fn current_maps(snapshot: &Snapshot) -> Result<usize> {
    let mut least: Option<usize> = None;
    for record in snapshot.records.all() {
        if !is_created(snapshot, &record.asset) && snapshot.declares(&record.asset) {
            let count = snapshot.descriptor(&record.asset)?.descriptor.maps.len();
            least = Some(least.map_or(count, |least| least.min(count)));
        }
    }
    Ok(least.unwrap_or(0))
}

/// The scene with the former bindings and camera references, but without the bindings whose map is
/// not among the first `maps`. Entities that were deleted since the bake have nothing to restore.
fn restored_scene(snapshot: &Snapshot, maps: usize) -> Result<Change> {
    let none = Value::Null;
    let mut edits = Edits::new(&snapshot.scene.document);
    for entity in &snapshot.entities {
        // The first record that knows the entity saw its original state.
        let mut records = snapshot.records.all();
        let prior: Option<&Value> = records
            .find_map(|record| record.prior.bindings.get(&entity.id))
            .and_then(Option::as_ref);
        let has_map = prior.and_then(map_index).is_none_or(|index| index < maps);
        // `null` is no binding too, and keeps the place of the former one in the text.
        let prior = if has_map {
            prior
        } else {
            entity.binding.as_ref().map(|_| &none)
        };
        if prior.and_then(binding_key) != entity.binding.as_ref().and_then(binding_key) {
            edits.set_binding(entity, prior)?;
        }
        let Some(camera) = &entity.camera else {
            continue;
        };
        let named = |record: &&BakeRecord| Some(record.asset.as_str()) == camera.asset.as_deref();
        let mut records = snapshot.records.all().filter(named).peekable();
        if records.peek().is_none() {
            continue;
        }
        let removed = is_created(snapshot, camera.asset.as_deref().unwrap_or_default());
        let prior = records.find_map(|record| record.prior.cameras.get(&entity.id));
        // `check_record` allows only this asset or none as the former one. A camera that is newer
        // than the bake keeps an asset that stays.
        if removed || prior.is_some_and(Option::is_none) {
            edits.set_camera(camera, None)?;
        }
    }
    edited_scene(&snapshot.scene, edits)
}

/// The project must load after a clear: every restored map must exist with the right length, and
/// a descriptor without maps needs an environment or a probe.
fn check_restorable(
    snapshot: &Snapshot,
    asset: &str,
    maps: &[MapEntry],
    has_probes: bool,
) -> Result<()> {
    let error = |message: String| record_error(&snapshot.site, RECORD_FILE, message);
    if maps.is_empty() && !has_probes {
        return Err(error(format!("{asset} would hold no light without maps")));
    }
    for map in maps {
        let length = confined_file(&snapshot.site.root, Path::new(&map.path))
            .ok()
            .and_then(|path| path.metadata().ok())
            .map(|found| found.len());
        if length != Some(files::payload_length(map.size)) {
            return Err(error(format!(
                "the former map {} of {asset} is missing or has another size",
                map.path
            )));
        }
    }
    Ok(())
}

/// Another scene may use the asset by now; without it the project would not load.
fn refuse_other_users(snapshot: &Snapshot, asset: &str) -> Result<()> {
    let root = &snapshot.site.root;
    let scenes = snapshot
        .assets
        .iter()
        .filter(|declared| matches!(declared.kind.as_str(), "scene" | "prefab"))
        .map(|declared| declared.path.as_path())
        .chain([snapshot.startup_scene.as_path()]);
    for scene in scenes {
        let path = confined_file(root, scene)?;
        if path == snapshot.scene.path {
            continue;
        }
        let document = json::Document::parse(read_bounded(&path, DOCUMENT_LIMIT)?)?;
        let uses = |entity: &json::Entity| {
            let camera = entity.camera.as_ref();
            camera.is_some_and(|camera| camera.asset.as_deref() == Some(asset))
        };
        if json::entities(&document)?.iter().any(uses) {
            let message = format!("The scene {} still uses {asset}", scene.display());
            return Err(Error::new("lightmap.asset.used", message)
                .at(path, "")
                .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lightmap::publish::support::{SCENE, Start, TestProject};
    use crate::lightmap::types::FaultKind;
    use serde_json::json;

    #[test]
    fn a_failed_clear_does_not_put_bindings_back_without_their_maps() {
        let project = TestProject::new(Start::Environment);
        project.bake(1.0, PublishOptions::default()).unwrap();
        let snapshot = Snapshot::read(&project.manifest(), None, None).unwrap();
        let plan = Plan::new(&snapshot, false).unwrap();
        let mut transaction = Transaction::new(Some((PublishStep::Descriptor, FaultKind::Error)));
        let Err(Failure::Error(error)) = plan.write(&snapshot, &mut transaction) else {
            panic!("the fault must stop the clear");
        };
        // Another program writes the descriptor before it is restored.
        let change = |project: &TestProject| {
            project.edit("gi.json", |gi| gi["global"]["intensity"] = json!(2.0));
        };
        change(&project);
        assert_eq!(transaction.roll_back(error).code(), "lightmap.restore");

        project.load();
        let expected = TestProject::new(Start::Environment);
        change(&expected);
        assert_eq!(project.files()[SCENE], expected.files()[SCENE]);
        project.clear(PublishOptions::default()).unwrap();
        assert_eq!(project.files(), expected.files());
    }
}
