//! Decides everything that a publish writes, and writes it in the order that keeps every state in
//! between loadable.
use super::files::{
    self, DESCRIPTOR_LIMIT, DOCUMENT_LIMIT, PENDING_LIMIT, PayloadFile, RECORD_LIMIT,
};
use super::json::{self, Descriptor, Edits, binding_key};
use super::rollback::{Failure, Transaction};
use super::usage;
use super::{Change, edited_scene, limited, record_text};
use crate::lightmap::error::LightmapToolError;
use crate::lightmap::state::{
    Known, MAX_ABANDONED, PENDING_FILE, RECORD_FILE, Snapshot, check_record, map_entries,
    record_error,
};
use crate::lightmap::types::{
    BakeRecord, BakeTarget, CollectedScene, PayloadRecord, PendingRecord, PriorState, PublishStep,
    Result,
};
use engine_lightmap::{BakeOutput, LightmapError, LightmapImage, Region, SkyMode};
use engine_project::indirect::{MAX_LIGHTMAPS, encode_rgb9e5};
use engine_project::rendering3d::{BakedLight, BakedLights, LightmapMode, MeshLightmap};
use engine_project::{Asset, Error};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The asset that receives the maps.
struct Destination {
    asset: String,
    /// Whether this bake or an earlier one created the asset.
    created: bool,
    /// Its descriptor, when the file exists.
    current: Option<Descriptor>,
    path: DescriptorPath,
    /// The new manifest, when the asset is not declared yet.
    manifest: Option<Change>,
}

enum DescriptorPath {
    Existing(PathBuf),
    /// In the directory of the scene, which may not exist yet.
    New,
}

/// Everything that a publish writes, decided before the first write.
pub(crate) struct Plan {
    pub(crate) record: BakeRecord,
    record_text: Vec<u8>,
    pending_text: Vec<u8>,
    destination: Destination,
    descriptor_text: Vec<u8>,
    scene: Change,
}

impl Plan {
    pub(crate) fn new(
        snapshot: &Snapshot,
        collected: &CollectedScene,
        output: &BakeOutput,
        replace_supplied: bool,
    ) -> Result<Self> {
        let destination = destination(snapshot, collected)?;
        let known = Known::new(&snapshot.site, snapshot.records.all());
        if !replace_supplied && has_supplied(snapshot, &destination, &known) {
            return Err(LightmapToolError::Supplied {
                asset: destination.asset,
            });
        }
        refuse_other_assets(snapshot, &destination)?;
        let payloads = payload_records(output, collected.texel_budget)?;
        let bindings = bindings(snapshot, collected, output)?;
        let cameras: BTreeMap<String, String> = snapshot
            .entities
            .iter()
            .filter(|entity| entity.camera.is_some())
            .map(|entity| (entity.id.clone(), destination.asset.clone()))
            .collect();
        if cameras.is_empty() {
            return Err(LightmapToolError::NoCamera);
        }
        let record = BakeRecord {
            version: 1,
            baker: concat!("engine-lightmap ", env!("CARGO_PKG_VERSION")).to_owned(),
            scene: snapshot.site.scene.clone().into(),
            asset: destination.asset.clone(),
            created_asset: destination.created,
            baked_lights: direct_lights(collected, &destination.asset),
            input_hash: collected.input_hash.clone(),
            exposure: collected.exposure,
            noise: output.stats.noise,
            prior: prior_state(snapshot, &destination, &known, &bindings),
            payloads,
            bindings,
            cameras,
        };
        // Never write a record that the next run would refuse.
        check_record(&snapshot.site, &record)
            .map_err(|message| record_error(&snapshot.site, RECORD_FILE, message))?;
        let maps = map_entries(&snapshot.site, &record.payloads);
        let maps = serde_json::to_value(maps).map_err(Error::from)?;
        let descriptor_text = match &destination.current {
            Some(current) => current.with_lightmaps(Some(&maps))?,
            None => {
                let descriptor = json!({ "version": 1, "lightmaps": maps });
                format!("{descriptor:#}\n")
            }
        };
        let plan = Self {
            scene: baked_scene(snapshot, &record)?,
            record_text: record_text(&record, RECORD_LIMIT)?,
            pending_text: pending_text(snapshot, &destination, &record)?,
            descriptor_text: limited(descriptor_text, DESCRIPTOR_LIMIT)?,
            destination,
            record,
        };
        let descriptor = match &plan.destination.path {
            DescriptorPath::Existing(path) => Some(path.clone()),
            DescriptorPath::New => {
                let site = &snapshot.site;
                usage::locate(&site.root, Path::new(&site.descriptor()))
            }
        };
        let kept = plan.kept_files(snapshot);
        usage::refuse_shared_files(snapshot, &kept, false, descriptor.as_slice())?;
        Ok(plan)
    }

    /// The steps up to `bake.json`, in the order that keeps every state in between loadable.
    pub(crate) fn write(
        &self,
        snapshot: &Snapshot,
        output: &BakeOutput,
        transaction: &mut Transaction,
    ) -> std::result::Result<(), Failure> {
        let directory = snapshot
            .site
            .create_directory(&mut transaction.directories)?;
        let records = &snapshot.records;
        transaction.write_pending(
            &directory.join(PENDING_FILE),
            records.pending_bytes.as_deref(),
            &self.pending_text,
        )?;
        transaction.reached(PublishStep::Pending)?;
        let listed: BTreeSet<&str> = records
            .all()
            .flat_map(|record| &record.payloads)
            .map(|payload| payload.file.as_str())
            .collect();
        for (payload, map) in self.record.payloads.iter().zip(&output.maps) {
            let path = directory.join(&payload.file);
            if files::check_payload(&path, payload)? != PayloadFile::Intact {
                let undo = !listed.contains(payload.file.as_str());
                transaction.write_payload(&path, &map_bytes(map)?, undo)?;
            }
        }
        transaction.reached(PublishStep::Payloads)?;
        let descriptor = match &self.destination.path {
            DescriptorPath::Existing(path) => path.clone(),
            DescriptorPath::New => directory.join("indirect.json"),
        };
        let before = self.destination.current.as_ref();
        let before = before.map(|current| current.document.text().as_bytes());
        transaction.change(&descriptor, before, Some(&self.descriptor_text))?;
        transaction.reached(PublishStep::Descriptor)?;
        if let Some(manifest) = &self.destination.manifest {
            manifest.write(transaction)?;
        }
        transaction.reached(PublishStep::Manifest)?;
        self.scene.write(transaction)?;
        transaction.reached(PublishStep::Scene)?;
        let finished = records.finished_bytes.as_deref();
        transaction.change(
            &directory.join(RECORD_FILE),
            finished,
            Some(&self.record_text),
        )?;
        transaction.reached(PublishStep::Record)
    }

    /// The maps that stay: those of this bake, and any that a clear would put back.
    pub(crate) fn kept_files(&self, snapshot: &Snapshot) -> BTreeSet<String> {
        let mut kept = usage::files_of(snapshot, self.record.prior.lightmaps.as_ref());
        kept.extend(self.record.payloads.iter().map(|map| map.file.clone()));
        kept
    }
}

/// Whether the asset or the scene holds something that no record lists.
fn has_supplied(snapshot: &Snapshot, destination: &Destination, known: &Known) -> bool {
    let mut maps = destination.current.iter().flat_map(|current| &current.maps);
    maps.any(|map| !known.map(map)) || !snapshot.entities.iter().all(|entity| known.bound(entity))
}

/// Finds the target in the files and checks that it is still the one that was collected.
fn destination(snapshot: &Snapshot, collected: &CollectedScene) -> Result<Destination> {
    let site = &snapshot.site;
    let named = snapshot.camera_asset()?;
    let (BakeTarget::Existing { asset, .. } | BakeTarget::New { asset, .. }) = &collected.target;
    if let Some(named) = named.filter(|named| named != asset) {
        let names = |entity: &&json::Entity| {
            let camera = entity.camera.as_ref();
            camera.is_some_and(|camera| camera.asset.as_deref() == Some(named))
        };
        let camera = snapshot.entities.iter().find(names);
        return Err(LightmapToolError::CameraConflict {
            camera: camera.map(|entity| entity.id.clone()).unwrap_or_default(),
            asset: named.to_owned(),
            target: asset.clone(),
        });
    }
    let mut records = snapshot.records.all();
    let created = records.any(|record| record.created_asset && record.asset == *asset);
    match &collected.target {
        BakeTarget::Existing { descriptor, .. } => {
            let found = snapshot.descriptor(asset)?;
            let path = fs::canonicalize(site.root.join(&descriptor.path)).ok();
            let text = found.descriptor.document.text();
            if path.as_ref() != Some(&found.path) || descriptor.hash != files::hash(text.as_bytes())
            {
                return Err(LightmapToolError::Conflict { path: found.path });
            }
            // A clear would not remove the asset from any other place.
            let mut assets = snapshot.assets.iter();
            if let Some(declared) = assets.find(|a| created && a.id == *asset) {
                usage::check_created_place(snapshot, declared)?;
            }
            Ok(Destination {
                asset: asset.clone(),
                created,
                current: Some(found.descriptor),
                path: DescriptorPath::Existing(found.path),
                manifest: None,
            })
        }
        BakeTarget::New { path, .. } => {
            if *asset != site.asset_id() || path != Path::new(&site.descriptor()) {
                let message = format!(
                    "The new asset must be {} at {}",
                    site.asset_id(),
                    site.descriptor()
                );
                return Err(Error::new("lightmap.target", message).into());
            }
            Ok(Destination {
                asset: asset.clone(),
                created: true,
                current: owned_descriptor(snapshot, created)?,
                path: DescriptorPath::New,
                manifest: declaration(snapshot, created)?,
            })
        }
    }
}

/// The descriptor that an interrupted run left at the place of the new one. Any other file there
/// is not the baker's to replace.
fn owned_descriptor(snapshot: &Snapshot, created: bool) -> Result<Option<Descriptor>> {
    let site = &snapshot.site;
    if !created {
        let path = site.file("indirect.json")?;
        return match path.map(|path| files::is_file(&path)).transpose()? {
            Some(true) => Err(record_error(
                site,
                "indirect.json",
                "the file exists, but no bake record lists it; move it away",
            )),
            _ => Ok(None),
        };
    }
    let Some(found) = snapshot.created_descriptor()? else {
        return Ok(None);
    };
    check_created(snapshot, &found.descriptor)?;
    Ok(Some(found.descriptor))
}

/// A created descriptor holds nothing but maps that the records list. Anything else was added by
/// someone and must not be lost.
pub(crate) fn check_created(snapshot: &Snapshot, descriptor: &Descriptor) -> Result<()> {
    let site = &snapshot.site;
    let payloads = snapshot.records.all().flat_map(|record| &record.payloads);
    let listed: BTreeSet<String> = payloads
        .map(|payload| site.relative(&payload.file))
        .collect();
    if descriptor.only_maps && descriptor.maps.iter().all(|map| listed.contains(&map.path)) {
        return Ok(());
    }
    Err(record_error(
        site,
        "indirect.json",
        "the descriptor holds more than the maps of the bake",
    ))
}

/// The manifest with the new asset, or `None` when an interrupted run has declared it already.
fn declaration(snapshot: &Snapshot, created: bool) -> Result<Option<Change>> {
    let site = &snapshot.site;
    let asset = Asset {
        id: site.asset_id(),
        path: site.descriptor().into(),
        kind: "indirect".to_owned(),
    };
    let same_file = |other: &Asset| {
        let path = other.path.to_string_lossy().replace('\\', "/");
        path.eq_ignore_ascii_case(&site.descriptor())
    };
    for other in &snapshot.assets {
        if created && *other == asset {
            return Ok(None);
        }
        if other.id == asset.id || same_file(other) {
            let message = format!("the manifest declares {} for something else", other.id);
            return Err(record_error(site, "indirect.json", message));
        }
    }
    // The loader accepts at most this many.
    if snapshot.assets.len() >= 65536 {
        return Err(LightmapError::Limit {
            what: "assets",
            value: snapshot.assets.len() as u64 + 1,
            max: 65536,
        }
        .into());
    }
    let manifest = &snapshot.manifest;
    let text = json::add_asset(&manifest.document, &asset)?;
    Change::edit(&manifest.path, manifest.bytes(), text, DOCUMENT_LIMIT).map(Some)
}

/// Refuses to bake into one asset while the state to restore belongs to another one:
///
/// - The destination lists maps of the other asset, so it is that asset under a new ID, or a copy.
///   Its maps would become the former state, and the real one would be lost.
/// - The other asset still lists maps of an earlier bake, and deleting those would break it.
/// - The other asset is gone, but the record holds its former maps.
fn refuse_other_assets(snapshot: &Snapshot, destination: &Destination) -> Result<()> {
    let current = destination.current.as_ref();
    let mut foreign = current
        .map(|current| usage::listed_files(snapshot, &current.maps))
        .unwrap_or_default();
    // A bake that was interrupted here has recorded the real former state already.
    let own = snapshot.records.all();
    for record in own.filter(|record| record.asset == destination.asset) {
        for payload in &record.payloads {
            foreign.remove(&payload.file);
        }
    }
    let records = snapshot.records.all();
    for record in records.filter(|record| record.asset != destination.asset) {
        let mut payloads = record.payloads.iter();
        if payloads.any(|payload| foreign.contains(&payload.file)) {
            let message = format!(
                "the asset {} lists maps that were baked into {}; if it is that asset under a new \
                 ID, give it the old ID again, otherwise remove those maps from it first",
                destination.asset, record.asset
            );
            return Err(record_error(&snapshot.site, RECORD_FILE, message));
        }
        let uses = |descriptor: &Descriptor| {
            let listed = usage::listed_files(snapshot, &descriptor.maps);
            record.payloads.iter().any(|map| listed.contains(&map.file))
        };
        let in_use = (snapshot.declares(&record.asset)
            && uses(&snapshot.descriptor(&record.asset)?.descriptor))
            || (record.created_asset && snapshot.created_descriptor()?.is_some());
        if in_use {
            let message = format!(
                "the last bake wrote {}; clear it before baking into {}",
                record.asset, destination.asset
            );
            return Err(record_error(&snapshot.site, RECORD_FILE, message));
        }
    }
    usage::refuse_lost_maps(snapshot)
}

/// Checks the maps and names them after their content.
fn payload_records(output: &BakeOutput, texel_budget: u64) -> Result<Vec<PayloadRecord>> {
    let limit = |what, value: usize, max: u64| LightmapError::Limit {
        what,
        value: value as u64,
        max,
    };
    if output.maps.is_empty() {
        return Err(LightmapToolError::NothingToBake);
    }
    if output.maps.len() > MAX_LIGHTMAPS {
        return Err(limit("lightmaps", output.maps.len(), MAX_LIGHTMAPS as u64).into());
    }
    let texels: usize = output.maps.iter().map(|map| map.pixels.len()).sum();
    if texels as u64 > texel_budget {
        return Err(limit("texels", texels, texel_budget).into());
    }
    let mut records = Vec::new();
    for (index, map) in output.maps.iter().enumerate() {
        let [width, height] = map.size;
        let valid = map
            .size
            .iter()
            .all(|edge| (1..=files::MAX_MAP_EDGE).contains(edge))
            && map.pixels.len() as u64 == u64::from(width) * u64::from(height);
        if !valid {
            return Err(LightmapError::Internal("a map has a wrong size").into());
        }
        let hash = files::hash(&map_bytes(map)?);
        records.push(PayloadRecord {
            file: files::payload_name(&hash, index, files::BAKED_FORMAT),
            size: map.size,
            hash,
        });
    }
    Ok(records)
}

/// The file of a map in [`files::BAKED_FORMAT`]: little-endian RGB9E5, top row first. Values that
/// the project loader would refuse in an RGB32F map are an error.
fn map_bytes(map: &LightmapImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(map.pixels.len() * 4);
    for texel in &map.pixels {
        let word = encode_rgb9e5(*texel)
            .ok_or(LightmapError::Internal("a map has a value out of range"))?;
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    Ok(bytes)
}

/// The `MeshLightmap` of every region.
fn bindings(
    snapshot: &Snapshot,
    collected: &CollectedScene,
    output: &BakeOutput,
) -> Result<BTreeMap<String, Value>> {
    let entities: BTreeSet<&str> = snapshot.entities.iter().map(|e| e.id.as_str()).collect();
    let mode = match collected.settings.sky {
        SkyMode::Baked => LightmapMode::Replace,
        SkyMode::Realtime => LightmapMode::Add,
    };
    let mut bindings = BTreeMap::new();
    for region in &output.regions {
        let instance = collected.input.instances.get(region.instance);
        let map = output.maps.get(region.lightmap);
        let (Some(instance), Some(map)) = (instance, map.filter(|map| fits(region, map.size)))
        else {
            return Err(LightmapError::Internal("a region lies outside its map").into());
        };
        let (scale, offset) = region.binding(map.size);
        let binding = MeshLightmap {
            version: 1,
            lightmap: region.lightmap,
            scale,
            offset,
            mode,
        };
        // Through text, so that numbers keep the short form of `f32`.
        let text = serde_json::to_string(&binding).map_err(Error::from)?;
        let value = serde_json::from_str(&text).map_err(Error::from)?;
        let entity = &instance.entity;
        if !entities.contains(entity.as_str()) || bindings.insert(entity.clone(), value).is_some() {
            return Err(LightmapError::Input {
                entity: entity.clone(),
                message: "a receiver must be one entity of the scene".to_owned(),
            }
            .into());
        }
    }
    if bindings.is_empty() {
        return Err(LightmapToolError::NothingToBake);
    }
    Ok(bindings)
}

fn fits(region: &Region, map: [u32; 2]) -> bool {
    (0..2).all(|axis| {
        let end = region.origin[axis].checked_add(region.size[axis]);
        region.size[axis] > 0 && end.is_some_and(|end| end <= map[axis])
    })
}

/// What a clear must restore. It comes from the records where they know it, the oldest first, and
/// from the files only for what no bake has touched, never from half-written files.
fn prior_state(
    snapshot: &Snapshot,
    destination: &Destination,
    known: &Known,
    bindings: &BTreeMap<String, Value>,
) -> PriorState {
    let mut prior = recorded_prior(snapshot, &destination.asset);
    let same_asset = |record: &BakeRecord| record.asset == destination.asset;
    if !destination.created && !snapshot.records.all().any(same_asset) {
        let current = destination.current.as_ref();
        prior.lightmaps = current.and_then(|current| current.lightmaps.clone());
    }
    for entity in &snapshot.entities {
        if entity.binding.is_some() || bindings.contains_key(&entity.id) {
            // A copy of a baked entity had no binding of its own.
            let supplied = entity.binding.clone();
            let supplied = supplied.filter(|binding| !known.baked_value(binding));
            prior.bindings.entry(entity.id.clone()).or_insert(supplied);
        }
        if let Some(camera) = &entity.camera {
            let asset = camera.asset.clone().filter(|_| !destination.created);
            prior.cameras.entry(entity.id.clone()).or_insert(asset);
        }
    }
    let ids: BTreeSet<&str> = snapshot.entities.iter().map(|e| e.id.as_str()).collect();
    prior.bindings.retain(|id, _| ids.contains(id.as_str()));
    prior.cameras.retain(|id, _| ids.contains(id.as_str()));
    prior
}

/// The former state by the records: the bindings of all, the maps and cameras of `asset`.
pub(crate) fn recorded_prior(snapshot: &Snapshot, asset: &str) -> PriorState {
    let mut prior = PriorState::default();
    let mut first = true;
    for record in snapshot.records.all() {
        for (entity, value) in &record.prior.bindings {
            let entry = prior.bindings.entry(entity.clone());
            entry.or_insert_with(|| value.clone());
        }
        if record.asset != asset {
            continue;
        }
        if std::mem::take(&mut first) {
            prior.lightmaps = record.prior.lightmaps.clone();
        }
        for (camera, value) in &record.prior.cameras {
            let entry = prior.cameras.entry(camera.clone());
            entry.or_insert_with(|| value.clone());
        }
    }
    prior
}

fn direct_lights(collected: &CollectedScene, asset: &str) -> Option<BakedLights> {
    use engine_lightmap::BakeLightShape;

    let mut entities = BTreeMap::<String, Vec<BakedLight>>::new();
    for light in collected.input.lights.iter().filter(|light| light.direct) {
        let kind = match &light.shape {
            BakeLightShape::Directional { .. } => BakedLight::Directional,
            BakeLightShape::Point { .. } => BakedLight::Point,
            BakeLightShape::Spot { .. } => BakedLight::Spot,
            BakeLightShape::Rectangle { .. } => BakedLight::Area,
        };
        entities.entry(light.entity.clone()).or_default().push(kind);
    }
    (!entities.is_empty()).then(|| BakedLights {
        asset: asset.to_owned(),
        entities,
    })
}

/// The scene with the bindings and camera references of `record` and no other bindings.
fn baked_scene(snapshot: &Snapshot, record: &BakeRecord) -> Result<Change> {
    let mut edits = Edits::new(&snapshot.scene.document);
    edits.set_baked_lights(record.baked_lights.as_ref())?;
    for entity in &snapshot.entities {
        let wanted = record.bindings.get(&entity.id);
        if wanted.and_then(binding_key) != entity.binding.as_ref().and_then(binding_key) {
            edits.set_binding(entity, wanted)?;
        }
        if let Some(camera) = entity.camera.as_ref().filter(|c| c.asset.is_none()) {
            edits.set_camera(camera, Some(&record.asset))?;
        }
    }
    edited_scene(&snapshot.scene, edits)
}

/// The pending record of this run. Interrupted attempts that left nothing behind are dropped.
fn pending_text(
    snapshot: &Snapshot,
    destination: &Destination,
    record: &BakeRecord,
) -> Result<Vec<u8>> {
    let (old, interrupted) = snapshot.records.history();
    let mut abandoned = Vec::new();
    for attempt in interrupted {
        if left_traces(snapshot, destination, &attempt)? {
            abandoned.push(attempt);
        }
    }
    // One place stays free, because a clear adds this run to the list when it is interrupted too.
    if abandoned.len() >= MAX_ABANDONED {
        let message = "eight bakes were interrupted; clear the scene before the next one";
        return Err(record_error(&snapshot.site, PENDING_FILE, message));
    }
    let pending = PendingRecord {
        old,
        abandoned,
        new: Some(record.clone()),
    };
    pending_record_text(pending, PENDING_LIMIT)
}

/// The text of a pending record. If the run is interrupted, a clear moves `new` to `abandoned`,
/// where every line has a deeper indent, so that longer text must fit too.
fn pending_record_text(pending: PendingRecord, limit: u64) -> Result<Vec<u8>> {
    let text = record_text(&pending, limit)?;
    let mut cleared = pending;
    cleared.abandoned.extend(cleared.new.take());
    record_text(&cleared, limit)?;
    Ok(text)
}

fn left_traces(
    snapshot: &Snapshot,
    destination: &Destination,
    attempt: &BakeRecord,
) -> Result<bool> {
    for payload in &attempt.payloads {
        if let Some(path) = snapshot.site.file(&payload.file)?
            && fs::symlink_metadata(path).is_ok()
        {
            return Ok(true);
        }
    }
    let maps = map_entries(&snapshot.site, &attempt.payloads);
    let current = destination.current.as_ref();
    let in_descriptor = current.is_some_and(|c| c.maps.iter().any(|map| maps.contains(map)));
    let in_scene = snapshot.entities.iter().any(|entity| {
        let written = attempt.bindings.get(&entity.id).and_then(binding_key);
        written.is_some() && written == entity.binding.as_ref().and_then(binding_key)
    });
    let in_manifest = attempt.created_asset
        && (snapshot.declares(&attempt.asset) || snapshot.created_descriptor()?.is_some());
    Ok(in_descriptor || in_scene || in_manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_record_leaves_room_for_the_longer_one_of_a_clear() {
        let binding = json!({"version": 1, "lightmap": 0, "scale": [0.5, 0.5],
            "offset": [0.0, 0.0], "mode": "replace"});
        let bindings: BTreeMap<String, Value> = (0..4096)
            .map(|index| (format!("entity-{index}"), binding.clone()))
            .collect();
        let record: BakeRecord = serde_json::from_value(json!({
            "version": 1, "baker": "test", "scene": "scenes/main.json", "asset": "gi",
            "created_asset": false, "input_hash": "", "exposure": 1.0, "noise": 0.0,
            "payloads": [], "bindings": bindings, "cameras": {},
            "prior": {"lightmaps": null, "bindings": {}, "cameras": {}},
        }))
        .unwrap();
        let pending = PendingRecord {
            old: None,
            abandoned: vec![record.clone()],
            new: Some(record.clone()),
        };
        let cleared = PendingRecord {
            old: None,
            abandoned: vec![record.clone(), record],
            new: None,
        };
        let written = record_text(&pending, PENDING_LIMIT).unwrap();
        let longer = record_text(&cleared, PENDING_LIMIT).unwrap().len() as u64;
        // Two bytes for each of more than ten lines of a binding.
        assert!(longer > written.len() as u64 + 4096 * 20);

        let text = pending_record_text(pending.clone(), longer).unwrap();
        assert_eq!(text, written);
        let error = pending_record_text(pending, longer - 1).unwrap_err();
        assert_eq!(error.code(), "lightmap.limit");
    }
}
