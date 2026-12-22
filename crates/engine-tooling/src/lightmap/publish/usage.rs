//! What still uses the files that a publish or a clear deletes.
use super::json::MapEntry;
use crate::lightmap::state::{RECORD_FILE, Snapshot, prior_maps, record_error};
use crate::lightmap::types::Result;
use engine_project::{Asset, confined_file};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// The file that a project path names. Paths are compared as files, resolved the way the project
/// loader does it, because one file has many spellings. A file that is missing keeps the place that
/// its path gives it. `None` when the path leads out of the project.
pub(crate) fn locate(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(file) = confined_file(root, path) {
        return Some(file);
    }
    let mut file = root.to_owned();
    for part in path.components() {
        match part {
            Component::Normal(part) => file.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(file)
}

/// Refuses unless the manifest declares the asset that a bake created as it was created: one
/// `indirect` asset at the fixed path, in any spelling. Anything else is not the baker's to remove.
pub(crate) fn check_created_place(snapshot: &Snapshot, created: &Asset) -> Result<()> {
    let site = &snapshot.site;
    let expected = site.descriptor();
    let own = locate(&site.root, Path::new(&expected));
    let named = snapshot.assets.iter().filter(|a| a.id == created.id);
    if created.kind == "indirect"
        && named.count() == 1
        && own.is_some()
        && locate(&site.root, &created.path) == own
    {
        return Ok(());
    }
    let message = format!(
        "a bake created the asset {} as one \"indirect\" asset at {expected}, but the manifest \
         declares it as \"{}\" at {}; move the file back and declare it as it was",
        created.id,
        created.kind,
        created.path.display()
    );
    Err(record_error(site, RECORD_FILE, message))
}

/// The names of the recorded maps that the former `lightmaps` list too.
pub(crate) fn files_of(snapshot: &Snapshot, lightmaps: Option<&Value>) -> BTreeSet<String> {
    listed_files(snapshot, &prior_maps(lightmaps).unwrap_or_default())
}

/// The names of the recorded maps that `maps` list too, in any spelling of their paths.
pub(crate) fn listed_files(snapshot: &Snapshot, maps: &[MapEntry]) -> BTreeSet<String> {
    let site = &snapshot.site;
    let resolve = |path: &str| locate(&site.root, Path::new(path));
    let used: BTreeSet<PathBuf> = maps.iter().filter_map(|map| resolve(&map.path)).collect();
    let payloads = snapshot.records.all().flat_map(|record| &record.payloads);
    payloads
        .map(|payload| &payload.file)
        .filter(|file| resolve(&site.relative(file)).is_some_and(|path| used.contains(&path)))
        .cloned()
        .collect()
}

/// Refuses while a record holds the former maps of an asset that the manifest does not declare any
/// more: they could not be put back, and without the record nobody would know them.
pub(crate) fn refuse_lost_maps(snapshot: &Snapshot) -> Result<()> {
    for record in snapshot.records.all() {
        let former = prior_maps(record.prior.lightmaps.as_ref()).unwrap_or_default();
        if !former.is_empty() && !snapshot.declares(&record.asset) {
            let message = format!(
                "the record holds the former maps of {}, which the manifest does not declare any \
                 more; declare that asset under this ID again",
                record.asset
            );
            return Err(record_error(&snapshot.site, RECORD_FILE, message));
        }
    }
    Ok(())
}

/// Refuses to delete a file that another asset of the project needs: a copy of the baked asset, or
/// the asset itself under a new ID. The project would not load any more.
///
/// All recorded maps that are not in `kept` go. With `removes_created` the asset that the bake
/// created goes too, with its descriptor. The descriptors in `rewritten` get other maps, so what
/// they list now does not count.
pub(crate) fn refuse_shared_files(
    snapshot: &Snapshot,
    kept: &BTreeSet<String>,
    removes_created: bool,
    rewritten: &[PathBuf],
) -> Result<()> {
    let site = &snapshot.site;
    let payloads = snapshot.records.all().flat_map(|record| &record.payloads);
    let removed: BTreeMap<PathBuf, &str> = payloads
        .map(|payload| payload.file.as_str())
        .filter(|file| !kept.contains(*file))
        .chain(removes_created.then_some("indirect.json"))
        .filter_map(|file| Some((locate(&site.root, Path::new(&site.relative(file)))?, file)))
        .collect();
    if removed.is_empty() {
        return Ok(());
    }
    let created = site.asset_id();
    for asset in &snapshot.assets {
        if removes_created && asset.id == created {
            continue;
        }
        let Some(path) = locate(&site.root, &asset.path) else {
            continue;
        };
        let mut used = removed.get(&path).copied();
        if used.is_none() && asset.kind == "indirect" && !rewritten.contains(&path) {
            let maps = snapshot.descriptor(&asset.id)?.descriptor.maps;
            used = maps.iter().find_map(|map| {
                let path = locate(&site.root, Path::new(&map.path))?;
                removed.get(&path).copied()
            });
        }
        if let Some(file) = used {
            let message = format!(
                "the asset {} uses {file}, which would be deleted; if it is the baked asset under \
                 a new ID, give it the old ID again, otherwise remove that use first",
                asset.id
            );
            return Err(record_error(site, RECORD_FILE, message));
        }
    }
    Ok(())
}
