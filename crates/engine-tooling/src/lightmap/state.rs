//! Whether the lightmaps of a scene are up to date, and the checks of the untrusted records that
//! decide it.
use super::error::LightmapToolError;
use super::publish::files::{
    self, DESCRIPTOR_LIMIT, DOCUMENT_LIMIT, MAX_MAP_EDGE, PENDING_LIMIT, PayloadFile, RECORD_LIMIT,
    Site,
};
use super::publish::json::{self, Descriptor, Document, Entity, MapEntry, binding_key};
use super::types::{
    BakeRecord, BakeState, CollectedScene, PayloadRecord, PendingRecord, Result, SourceFile,
};
use engine_project::indirect::MAX_LIGHTMAPS;
use engine_project::{Asset, Error, confined_file, schema::read_bounded};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Most interrupted attempts that a pending record keeps.
pub(super) const MAX_ABANDONED: usize = 8;
pub(super) const RECORD_FILE: &str = "bake.json";
pub(super) const PENDING_FILE: &str = "bake.pending.json";

/// The state as far as the files alone decide it: [`BakeState::Missing`],
/// [`BakeState::Incomplete`] or [`BakeState::Supplied`]. `None` means [`BakeState::Fresh`] or
/// [`BakeState::Stale`], which needs [`state()`]. The startup scene is checked when `scene` is
/// absent.
///
/// # Errors
/// Returns [`LightmapToolError::CameraConflict`] when cameras name different assets,
/// [`LightmapToolError::Record`] for a damaged record, and [`LightmapToolError::Project`] when the
/// manifest, the scene, the descriptor or a map cannot be read.
pub fn preflight(manifest: &Path, scene: Option<&Path>) -> Result<Option<BakeState>> {
    Snapshot::read(manifest, scene, None)?.outputs()
}

/// Repeats the checks of [`preflight`], then compares the input hash.
///
/// # Errors
/// Returns the errors of [`preflight`].
pub fn state(collected: &CollectedScene) -> Result<BakeState> {
    let snapshot = Snapshot::read(&collected.manifest.path, Some(&collected.scene.path), None)?;
    if let Some(state) = snapshot.outputs()? {
        return Ok(state);
    }
    let fresh = snapshot
        .records
        .finished
        .is_some_and(|record| record.input_hash == collected.input_hash);
    Ok(if fresh {
        BakeState::Fresh
    } else {
        BakeState::Stale
    })
}

/// A project file as it was read.
pub(super) struct Source {
    pub(super) path: PathBuf,
    pub(super) document: Document,
}

impl Source {
    /// Reads a file and compares it with what `collect` read before it is parsed.
    fn read(path: PathBuf, expected: Option<&SourceFile>) -> Result<Self> {
        let bytes = read_bounded(&path, DOCUMENT_LIMIT)?;
        if expected.is_some_and(|expected| expected.hash != files::hash(&bytes)) {
            return Err(LightmapToolError::Conflict { path });
        }
        let document = Document::parse(bytes).map_err(|error| error.at(path.as_path(), ""))?;
        Ok(Self { path, document })
    }

    pub(super) fn bytes(&self) -> &[u8] {
        self.document.text().as_bytes()
    }
}

/// The descriptor of an `indirect` asset.
pub(super) struct Target {
    pub(super) path: PathBuf,
    pub(super) descriptor: Descriptor,
}

/// The files of one scene, read once.
pub(super) struct Snapshot {
    pub(super) site: Site,
    pub(super) manifest: Source,
    pub(super) scene: Source,
    pub(super) startup_scene: PathBuf,
    pub(super) assets: Vec<Asset>,
    pub(super) entities: Vec<Entity>,
    pub(super) records: Records,
}

impl Snapshot {
    /// Reads the scene, or the startup scene when `scene` is absent. With `expected`, a manifest or
    /// scene that changed since then is [`LightmapToolError::Conflict`].
    pub(super) fn read(
        manifest: &Path,
        scene: Option<&Path>,
        expected: Option<&CollectedScene>,
    ) -> Result<Self> {
        let path = fs::canonicalize(manifest)
            .map_err(|error| Error::from(error).at(manifest.to_owned(), ""))?;
        let root = path
            .parent()
            .ok_or_else(|| Error::new("project.path.invalid", "Manifest has no parent"))?
            .to_owned();
        let manifest = Source::read(path, expected.map(|expected| &expected.manifest))?;
        let json::Manifest {
            startup_scene,
            assets,
        } = json::manifest(&manifest.document)?;
        let (path, name) = match scene {
            Some(scene) => files::locate_scene(&root, scene)?,
            // The manifest is untrusted: `confined_file` refuses an absolute path unopened.
            None => {
                let path = confined_file(&root, &startup_scene)?;
                files::locate_scene(&root, &path)?
            }
        };
        let scene = Source::read(path, expected.map(|expected| &expected.scene))?;
        let site = Site::new(root, name, &json::scene_id(&scene.document)?);
        Ok(Self {
            entities: json::entities(&scene.document)?,
            records: Records::read(&site)?,
            site,
            manifest,
            scene,
            startup_scene,
            assets,
        })
    }

    /// The one asset that the cameras name.
    pub(super) fn camera_asset(&self) -> Result<Option<&str>> {
        let mut target: Option<&str> = None;
        for entity in &self.entities {
            let Some(asset) = entity.camera.as_ref().and_then(|c| c.asset.as_deref()) else {
                continue;
            };
            match target {
                Some(target) if target != asset => {
                    return Err(LightmapToolError::CameraConflict {
                        camera: entity.id.clone(),
                        asset: asset.to_owned(),
                        target: target.to_owned(),
                    });
                }
                _ => target = Some(asset),
            }
        }
        Ok(target)
    }

    pub(super) fn declares(&self, asset: &str) -> bool {
        self.assets.iter().any(|declared| declared.id == asset)
    }

    /// Reads the descriptor of a declared `indirect` asset. The path comes from the manifest, so
    /// it must stay inside the project and must not be one of the other files of a bake.
    pub(super) fn descriptor(&self, asset: &str) -> Result<Target> {
        let mut declared = self.assets.iter().filter(|declared| declared.id == asset);
        let found = declared
            .next()
            .ok_or_else(|| Error::new("project.asset.unknown", format!("Unknown asset {asset}")))?;
        if declared.next().is_some() {
            let message = format!("Duplicate asset {asset}");
            return Err(Error::new("project.asset.id.duplicate", message).into());
        }
        if found.kind != "indirect" {
            let message = format!("Asset {asset} must be indirect");
            return Err(Error::new("project.asset.kind", message).into());
        }
        let path = confined_file(&self.site.root, &found.path)?;
        if path == self.manifest.path || path == self.scene.path {
            let message = format!("The descriptor of {asset} is the manifest or the scene");
            return Err(Error::new("lightmap.path", message).into());
        }
        let descriptor = Descriptor::parse(read_bounded(&path, DESCRIPTOR_LIMIT)?)
            .map_err(|error| error.at(path.as_path(), ""))?;
        Ok(Target { path, descriptor })
    }

    /// Reads the descriptor file of the asset that a bake creates, declared or not.
    pub(super) fn created_descriptor(&self) -> Result<Option<Target>> {
        let Some(path) = self.site.file("indirect.json")? else {
            return Ok(None);
        };
        let Some(bytes) = files::read_file(&path, DESCRIPTOR_LIMIT)? else {
            return Ok(None);
        };
        let descriptor = Descriptor::parse(bytes).map_err(|error| error.at(path.as_path(), ""))?;
        Ok(Some(Target { path, descriptor }))
    }

    /// The state without the input hash; `None` when the outputs match the record.
    pub(super) fn outputs(&self) -> Result<Option<BakeState>> {
        let asset = self.camera_asset()?;
        let maps = match asset {
            Some(asset) => self.descriptor(asset)?.descriptor.maps,
            None => Vec::new(),
        };
        let known = Known::new(&self.site, self.records.all());
        if maps.iter().any(|map| !known.map(map)) || self.entities.iter().any(|e| !known.bound(e)) {
            return Ok(Some(BakeState::Supplied));
        }
        if self.records.pending.is_some() {
            return Ok(Some(BakeState::Incomplete));
        }
        let Some(record) = &self.records.finished else {
            return Ok(Some(BakeState::Missing));
        };
        let matches = asset == Some(record.asset.as_str())
            && maps == map_entries(&self.site, &record.payloads)
            && self.bindings_match(record)
            && self.cameras_match(record)
            && self.scene.document.baked_lights()? == record.baked_lights
            && self.payloads_match(record)?;
        Ok((!matches).then_some(BakeState::Incomplete))
    }

    fn bindings_match(&self, record: &BakeRecord) -> bool {
        let found: BTreeMap<&str, _> = self
            .entities
            .iter()
            .filter_map(|e| Some((e.id.as_str(), binding_key(e.binding.as_ref()?))))
            .collect();
        let recorded: BTreeMap<&str, _> = record
            .bindings
            .iter()
            .map(|(entity, value)| (entity.as_str(), binding_key(value)))
            .collect();
        found == recorded
    }

    fn cameras_match(&self, record: &BakeRecord) -> bool {
        let cameras = |entity: &&Entity| entity.camera.is_some();
        self.entities.iter().filter(cameras).count() == record.cameras.len()
            && self.entities.iter().filter(cameras).all(|entity| {
                let asset = entity.camera.as_ref().and_then(|c| c.asset.as_deref());
                asset.is_some() && record.cameras.get(&entity.id).map(String::as_str) == asset
            })
    }

    fn payloads_match(&self, record: &BakeRecord) -> Result<bool> {
        for payload in &record.payloads {
            let Some(path) = self.site.file(&payload.file)? else {
                return Ok(false);
            };
            if files::check_payload(&path, payload)? != PayloadFile::Intact {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The `lightmaps` entries of recorded maps.
pub(super) fn map_entries(site: &Site, payloads: &[PayloadRecord]) -> Vec<MapEntry> {
    payloads
        .iter()
        .map(|payload| MapEntry {
            size: payload.size,
            path: site.relative(&payload.file),
            format: files::payload_format(payload),
        })
        .collect()
}

/// What the baker has written or found, by the records. Everything else was supplied by someone.
#[derive(Default)]
pub(super) struct Known {
    maps: BTreeSet<String>,
    entities: BTreeSet<String>,
    values: BTreeSet<String>,
}

impl Known {
    pub(super) fn new<'a>(site: &Site, records: impl Iterator<Item = &'a BakeRecord>) -> Self {
        let mut known = Self::default();
        for record in records {
            let written = map_entries(site, &record.payloads);
            let prior = prior_maps(record.prior.lightmaps.as_ref()).unwrap_or_default();
            let paths = written.into_iter().chain(prior).map(|map| map.path);
            known.maps.extend(paths);
            known.entities.extend(record.bindings.keys().cloned());
            known.entities.extend(record.prior.bindings.keys().cloned());
            let values = record.bindings.values().filter_map(binding_key);
            known.values.extend(values);
        }
        known
    }

    pub(super) fn map(&self, map: &MapEntry) -> bool {
        self.maps.contains(&map.path)
    }

    /// Whether the binding of an entity, if any, is the baker's. A copy of a baked entity has a
    /// baked binding under a new ID.
    pub(super) fn bound(&self, entity: &Entity) -> bool {
        entity
            .binding
            .as_ref()
            .is_none_or(|binding| self.entities.contains(&entity.id) || self.baked_value(binding))
    }

    /// Whether a bake wrote this binding to any entity.
    pub(super) fn baked_value(&self, binding: &Value) -> bool {
        binding_key(binding).is_some_and(|key| self.values.contains(&key))
    }
}

/// The records of a scene. They are untrusted, but checked: names, hashes, sizes, bindings and
/// references have the only form that a bake writes.
pub(super) struct Records {
    pub(super) finished: Option<BakeRecord>,
    pub(super) pending: Option<PendingRecord>,
    pub(super) finished_bytes: Option<Vec<u8>>,
    pub(super) pending_bytes: Option<Vec<u8>>,
}

impl Records {
    fn read(site: &Site) -> Result<Self> {
        let (finished, finished_bytes) =
            read_record::<BakeRecord>(site, RECORD_FILE, RECORD_LIMIT)?.unzip();
        let (pending, pending_bytes) =
            read_record::<PendingRecord>(site, PENDING_FILE, PENDING_LIMIT)?.unzip();
        let records = Self {
            finished,
            pending,
            finished_bytes,
            pending_bytes,
        };
        if let Some(record) = &records.finished {
            check_record(site, record)
                .map_err(|message| record_error(site, RECORD_FILE, message))?;
        }
        if let Some(pending) = &records.pending {
            let error = |message| record_error(site, PENDING_FILE, message);
            // The next run adds `new` to the list, and must be able to read what it wrote.
            if pending.abandoned.len() + usize::from(pending.new.is_some()) > MAX_ABANDONED {
                return Err(error("more than 8 interrupted bakes".to_owned()));
            }
            for record in pending_records(pending) {
                check_record(site, record).map_err(error)?;
            }
        }
        Ok(records)
    }

    /// All records, the oldest first. `bake.json` comes last while a pending record exists, since
    /// the interrupted run may have written it.
    pub(super) fn all(&self) -> impl Iterator<Item = &BakeRecord> {
        let pending = self.pending.iter().flat_map(pending_records);
        pending.chain(&self.finished)
    }

    /// The last finished bake and the interrupted ones, for the next pending record. The order is
    /// that of [`Self::all`], so a crash does not change which former state is the oldest. There can
    /// be one more than [`MAX_ABANDONED`], and that one is `bake.json`.
    pub(super) fn history(&self) -> (Option<BakeRecord>, Vec<BakeRecord>) {
        let Some(pending) = &self.pending else {
            return (self.finished.clone(), Vec::new());
        };
        // Someone may have put another `bake.json` beside the pending record. Its maps count too, and
        // the next bake replaces it, so the pending record must list it.
        let finished = self.finished.as_ref();
        let other = finished.filter(|record| pending_records(pending).all(|r| r != *record));
        let interrupted = pending.abandoned.iter().chain(&pending.new).chain(other);
        (pending.old.clone(), interrupted.cloned().collect())
    }
}

fn pending_records(pending: &PendingRecord) -> impl Iterator<Item = &BakeRecord> {
    let old = pending.old.iter();
    old.chain(&pending.abandoned).chain(&pending.new)
}

pub(super) fn record_error(
    site: &Site,
    file: &str,
    message: impl Into<String>,
) -> LightmapToolError {
    LightmapToolError::Record {
        path: site.relative(file).into(),
        message: message.into(),
    }
}

fn read_record<T: DeserializeOwned>(
    site: &Site,
    file: &str,
    limit: u64,
) -> Result<Option<(T, Vec<u8>)>> {
    let Some(path) = site.file(file)? else {
        return Ok(None);
    };
    let Some(bytes) = files::read_file(&path, limit)? else {
        return Ok(None);
    };
    match serde_json::from_slice(&bytes) {
        Ok(record) => Ok(Some((record, bytes))),
        Err(error) => Err(record_error(site, file, error.to_string())),
    }
}

/// Checks everything that a record names. The files that a bake deletes are found through the
/// payload names, so a name must follow from its hash and its place.
pub(super) fn check_record(site: &Site, record: &BakeRecord) -> std::result::Result<(), String> {
    let check = |valid: bool, message: &str| valid.then_some(()).ok_or_else(|| message.to_owned());
    check(record.version == 1, "only version 1 is supported")?;
    check(
        record.scene == Path::new(&site.scene),
        "it belongs to another scene",
    )?;
    check(!record.asset.is_empty(), "it names no asset")?;
    check(
        !record.created_asset || record.asset == site.asset_id(),
        "a bake does not create an asset of this name",
    )?;
    check(
        (1..=MAX_LIGHTMAPS).contains(&record.payloads.len()),
        "it must list 1 to 8 maps",
    )?;
    for (index, payload) in record.payloads.iter().enumerate() {
        check(is_hash(&payload.hash), "a map has no BLAKE3 hash")?;
        check(
            payload.file
                == files::payload_name(&payload.hash, index, files::payload_format(payload)),
            "a map has a name that does not follow from its content",
        )?;
        check(valid_size(payload.size), "a map has an invalid size")?;
    }
    let bindings = record.bindings.values();
    let prior_bindings = record.prior.bindings.values().flatten();
    check(
        bindings
            .chain(prior_bindings)
            .all(|value| binding_key(value).is_some()),
        "a binding is not a valid MeshLightmap",
    )?;
    check(
        record.cameras.values().all(|asset| *asset == record.asset),
        "a camera has another asset than the bake",
    )?;
    let mut prior_cameras = record.prior.cameras.values().flatten();
    check(
        prior_cameras.all(|asset| *asset == record.asset && !record.created_asset),
        "a camera had another asset than the bake",
    )?;
    check(
        !record.created_asset || record.prior.lightmaps.is_none(),
        "a created asset cannot have had maps",
    )?;
    check(
        prior_maps(record.prior.lightmaps.as_ref()).is_some(),
        "the former lightmaps are invalid",
    )
}

fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_size(size: [u32; 2]) -> bool {
    size.iter().all(|edge| (1..=MAX_MAP_EDGE).contains(edge))
}

/// The former `lightmaps` of a descriptor, or `None` when they are not what the project loader
/// accepts.
pub(super) fn prior_maps(lightmaps: Option<&Value>) -> Option<Vec<MapEntry>> {
    let Some(lightmaps) = lightmaps else {
        return Some(Vec::new());
    };
    let maps: Vec<MapEntry> = serde_json::from_value(lightmaps.clone()).ok()?;
    let confined = |map: &MapEntry| {
        let path = Path::new(&map.path);
        !map.path.is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
    };
    (maps.len() <= MAX_LIGHTMAPS && maps.iter().all(|m| valid_size(m.size) && confined(m)))
        .then_some(maps)
}
