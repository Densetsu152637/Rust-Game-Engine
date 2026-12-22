//! `AcousticWorldDocument`: the serialisable source of an acoustic world (section
//! 7.6, asset kind `"acoustics"`). It stores source geometry, never a trusted BVH:
//! loading replays it through [`AcousticWorldBuilder`], so every limit and
//! validation rule applies again, and the BVH is rebuilt.
//!
//! Replay order is fixed: materials, meshes, instances, volumes, then the proxy, so
//! `MeshId`s and `InstanceId`s in the document are the builder's ids. The content
//! hash is FNV-1a 64 over a canonical little-endian encoding of every field except
//! `content_hash` itself (floats by their bit patterns), written as
//! `"fnv1a64:<16 hex digits>"`.
//!
//! Version 1 documents stored four-band materials (125 / 500 / 2000 / 8000
//! Hz). They still load: deserialising one checks its hash over the stored
//! four-band values, maps the materials to the current bands by the
//! [`crate::bands`] rule, and yields a current-version document (resealed when
//! it was sealed).

use crate::{
    AcousticMaterial, AcousticMesh, AcousticVolume, AcousticWorld, AcousticWorldBuilder,
    AcousticsError, Affine3, Enclosure, Footprint, Footprint2D, MeshId, Mobility, Proxy2DSettings,
    ProxyMapping, ProxyPlane, Result, VolumeKind, VolumeShape, WorldLimits,
};

/// Current document version (2: materials carry [`crate::BANDS`] bands).
pub const DOCUMENT_VERSION: u32 = 2;
/// Version whose materials use the four-band layout; migrated on load.
pub const LEGACY_DOCUMENT_VERSION: u32 = 1;
/// Largest serialized document accepted by loaders (section 7.6).
pub const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;

/// One instance of a document mesh.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DocumentInstance {
    /// Index of the mesh in the document.
    pub mesh: MeshId,
    /// World-from-object transform.
    pub transform: Affine3,
    /// Static or dynamic.
    pub mobility: Mobility,
    /// 8-bit instance mask.
    pub mask: u8,
}
/// One acoustic volume and where it sits.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DocumentVolume {
    /// The volume.
    pub volume: AcousticVolume,
    /// World-from-object transform of the volume.
    pub transform: Affine3,
}
/// The inputs of the 2D proxy.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DocumentProxy {
    /// Footprints in game units.
    pub footprints: Vec<Footprint>,
    /// How the footprints are extruded and enclosed.
    pub settings: Proxy2DSettings,
}

/// The serialisable source of an acoustic world (see the module documentation).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "RawDocument")]
pub struct AcousticWorldDocument {
    /// Format version, [`DOCUMENT_VERSION`] for new documents.
    pub version: u32,
    /// The scene the geometry was baked from (informational).
    #[serde(default)]
    pub source_scene: Option<String>,
    /// Materials, in `MaterialId` order.
    pub materials: Vec<AcousticMaterial>,
    /// Meshes, in `MeshId` order.
    #[serde(default)]
    pub meshes: Vec<AcousticMesh>,
    /// Instances, in `InstanceId` order.
    #[serde(default)]
    pub instances: Vec<DocumentInstance>,
    /// Acoustic volumes.
    #[serde(default)]
    pub volumes: Vec<DocumentVolume>,
    /// The 2D proxy, if the world has one.
    #[serde(default)]
    pub proxy: Option<DocumentProxy>,
    /// [`Self::compute_hash`] of the other fields; empty skips the check.
    #[serde(default)]
    pub content_hash: String,
}

fn invalid(message: impl Into<String>) -> AcousticsError {
    AcousticsError::new("acoustics.world.invalid", message)
}

/// Absorption, scattering and transmission of one material, as hashed.
type MaterialFloats<'a> = (&'a [f32], f32, &'a [f32]);

/// A material as stored, with band lists of any length.
#[derive(serde::Deserialize)]
struct RawMaterial {
    absorption: Vec<f32>,
    scattering: f32,
    transmission: Vec<f32>,
}

/// The document as stored, before band migration.
#[derive(serde::Deserialize)]
struct RawDocument {
    version: u32,
    #[serde(default)]
    source_scene: Option<String>,
    materials: Vec<RawMaterial>,
    #[serde(default)]
    meshes: Vec<AcousticMesh>,
    #[serde(default)]
    instances: Vec<DocumentInstance>,
    #[serde(default)]
    volumes: Vec<DocumentVolume>,
    #[serde(default)]
    proxy: Option<DocumentProxy>,
    #[serde(default)]
    content_hash: String,
}

impl TryFrom<RawDocument> for AcousticWorldDocument {
    type Error = AcousticsError;

    /// Converts the stored band lists. A version 1 document has its hash
    /// checked over the stored values, then becomes a current-version document.
    fn try_from(raw: RawDocument) -> Result<Self> {
        let materials = raw
            .materials
            .iter()
            .map(|m| {
                let bands = |v: &[f32]| {
                    crate::bands::bands_from_slice(v).ok_or_else(|| {
                        invalid(format!(
                            "material band lists need {} or {} values, got {}",
                            crate::BANDS,
                            crate::bands::LEGACY_BANDS,
                            v.len()
                        ))
                    })
                };
                Ok(AcousticMaterial {
                    absorption: bands(&m.absorption)?,
                    scattering: m.scattering,
                    transmission: bands(&m.transmission)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut doc = Self {
            version: raw.version,
            source_scene: raw.source_scene,
            materials,
            meshes: raw.meshes,
            instances: raw.instances,
            volumes: raw.volumes,
            proxy: raw.proxy,
            content_hash: raw.content_hash,
        };
        if doc.version == LEGACY_DOCUMENT_VERSION {
            let stored: Vec<MaterialFloats<'_>> = raw
                .materials
                .iter()
                .map(|m| (&m.absorption[..], m.scattering, &m.transmission[..]))
                .collect();
            if !doc.content_hash.is_empty() {
                if doc.content_hash != doc.hash_with(LEGACY_DOCUMENT_VERSION, &stored) {
                    return Err(invalid("acoustic world document content hash mismatch"));
                }
                doc.version = DOCUMENT_VERSION;
                doc.seal();
            }
            doc.version = DOCUMENT_VERSION;
        }
        Ok(doc)
    }
}

struct Fnv(u64);
impl Fnv {
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn len(&mut self, n: usize) {
        self.bytes(&(n as u64).to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    fn floats(&mut self, v: &[f32]) {
        self.len(v.len());
        for &x in v {
            self.f32(x);
        }
    }
    fn tag(&mut self, t: u8) {
        self.bytes(&[t]);
    }
}

/// Hashes the 2D proxy part of a document.
fn hash_proxy(h: &mut Fnv, p: &DocumentProxy) {
    h.len(p.footprints.len());
    for f in &p.footprints {
        match &f.shape {
            Footprint2D::Rect {
                center,
                half_extents,
                rotation,
            } => {
                h.tag(0);
                h.floats(center);
                h.floats(half_extents);
                h.f32(*rotation);
            }
            Footprint2D::Circle { center, radius } => {
                h.tag(1);
                h.floats(center);
                h.f32(*radius);
            }
            Footprint2D::Capsule {
                center,
                half_height,
                radius,
                rotation,
            } => {
                h.tag(2);
                h.floats(center);
                h.floats(&[*half_height, *radius, *rotation]);
            }
            Footprint2D::Polygon { points } => {
                h.tag(3);
                h.len(points.len());
                for p in points {
                    h.floats(p);
                }
            }
        }
        h.u32(u32::from(f.material.0));
        h.tag(matches!(f.mobility, Mobility::Dynamic) as u8);
    }
    let s = &p.settings;
    h.tag(matches!(s.plane, ProxyPlane::TopDown) as u8);
    h.floats(&[
        s.units_per_meter,
        s.depth_m,
        s.wall_height_m,
        s.ear_height_m,
    ]);
    for b in [s.enclose_depth, s.floor, s.ceiling, s.open_sky] {
        h.tag(b as u8);
    }
    match s.enclosure {
        Enclosure::None => h.tag(0),
        Enclosure::Auto { margin_m } => {
            h.tag(1);
            h.f32(margin_m);
        }
        Enclosure::Bounds { min, max } => {
            h.tag(2);
            h.floats(&min);
            h.floats(&max);
        }
    }
    for m in [
        s.material,
        s.floor_material,
        s.ceiling_material,
        s.side_material,
    ] {
        h.u32(u32::from(m.0));
    }
}

impl AcousticWorldDocument {
    /// An empty current-version document; `source_scene` names the scene it came from.
    pub fn new(source_scene: Option<String>) -> Self {
        Self {
            version: DOCUMENT_VERSION,
            source_scene,
            materials: Vec::new(),
            meshes: Vec::new(),
            instances: Vec::new(),
            volumes: Vec::new(),
            proxy: None,
            content_hash: String::new(),
        }
    }

    /// Canonical content hash of everything except `content_hash`.
    pub fn compute_hash(&self) -> String {
        let materials: Vec<MaterialFloats<'_>> = self
            .materials
            .iter()
            .map(|m| (&m.absorption[..], m.scattering, &m.transmission[..]))
            .collect();
        self.hash_with(self.version, &materials)
    }

    /// The content hash with `version` and the material values given
    /// separately (a legacy document hashes its stored four-band values).
    fn hash_with(&self, version: u32, materials: &[MaterialFloats<'_>]) -> String {
        let mut h = Fnv(0xcbf2_9ce4_8422_2325);
        h.u32(version);
        match &self.source_scene {
            Some(s) => {
                h.tag(1);
                h.len(s.len());
                h.bytes(s.as_bytes());
            }
            None => h.tag(0),
        }
        h.len(materials.len());
        for (absorption, scattering, transmission) in materials {
            h.floats(absorption);
            h.f32(*scattering);
            h.floats(transmission);
        }
        h.len(self.meshes.len());
        for mesh in &self.meshes {
            h.len(mesh.positions.len());
            for p in &mesh.positions {
                h.floats(p);
            }
            h.len(mesh.triangles.len());
            for t in &mesh.triangles {
                t.iter().for_each(|&v| h.u32(v));
            }
            h.len(mesh.materials.len());
            for m in &mesh.materials {
                h.u32(u32::from(m.0));
            }
        }
        let mobility = |h: &mut Fnv, m: Mobility| h.tag(matches!(m, Mobility::Dynamic) as u8);
        h.len(self.instances.len());
        for i in &self.instances {
            h.u32(i.mesh.0);
            h.floats(&i.transform);
            mobility(&mut h, i.mobility);
            h.tag(i.mask);
        }
        h.len(self.volumes.len());
        for v in &self.volumes {
            match v.volume.shape {
                VolumeShape::Box { half_extents } => {
                    h.tag(0);
                    h.floats(&half_extents);
                }
                VolumeShape::Mesh(id) => {
                    h.tag(1);
                    h.u32(id.0);
                }
            }
            match v.volume.kind {
                VolumeKind::Solid => h.tag(0),
                VolumeKind::Room { open_faces } => {
                    h.tag(1);
                    h.tag(open_faces);
                }
            }
            h.u32(u32::from(v.volume.material.0));
            mobility(&mut h, v.volume.mobility);
            h.floats(&v.transform);
        }
        match &self.proxy {
            None => h.tag(0),
            Some(p) => {
                h.tag(1);
                hash_proxy(&mut h, p);
            }
        }
        format!("fnv1a64:{:016x}", h.0)
    }

    /// Sets `content_hash` from the current contents.
    pub fn seal(&mut self) {
        self.content_hash = self.compute_hash();
    }

    /// Checks the version and (when present) the hash, then replays the document
    /// into a builder under `limits`.
    ///
    /// # Errors
    /// `acoustics.world.invalid` for an unsupported version, a content hash mismatch or a
    /// missing mesh reference; otherwise the error of the builder call that rejected the
    /// contents.
    pub fn to_builder(
        &self,
        limits: WorldLimits,
    ) -> Result<(AcousticWorldBuilder, Option<ProxyMapping>)> {
        if self.version != DOCUMENT_VERSION {
            return Err(invalid(format!(
                "unsupported acoustic world document version {}",
                self.version
            )));
        }
        if !self.content_hash.is_empty() && self.content_hash != self.compute_hash() {
            return Err(invalid("acoustic world document content hash mismatch"));
        }
        let mut b = AcousticWorldBuilder::new(limits);
        for m in &self.materials {
            b.add_material(*m)?;
        }
        for mesh in &self.meshes {
            b.add_mesh(mesh.clone())?;
        }
        for i in &self.instances {
            if i.mesh.0 as usize >= self.meshes.len() {
                return Err(invalid(format!("instance references mesh {}", i.mesh.0)));
            }
            b.add_instance(i.mesh, i.transform, i.mobility, i.mask)?;
        }
        for v in &self.volumes {
            if let VolumeShape::Mesh(id) = v.volume.shape
                && id.0 as usize >= self.meshes.len()
            {
                return Err(invalid(format!("volume references mesh {}", id.0)));
            }
            b.add_volume(v.volume, v.transform)?;
        }
        let proxy = match &self.proxy {
            Some(p) => Some(b.add_proxy_2d(&p.footprints, &p.settings)?),
            None => None,
        };
        Ok((b, proxy))
    }

    /// Validates and builds the world (the proxy mapping is also `world.proxy()`).
    ///
    /// # Errors
    /// The errors of [`Self::to_builder`] and [`AcousticWorldBuilder::build`].
    pub fn build(&self, limits: WorldLimits) -> Result<AcousticWorld> {
        self.to_builder(limits)?.0.build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bands::from_legacy_bands;

    /// A sealed version 1 document as a four-band file would contain it.
    fn legacy_json(tamper: bool) -> (String, [f32; 4], [f32; 4]) {
        let absorption = [0.1, 0.2, 0.3, 0.4];
        let transmission = [0.01, 0.02, 0.03, 0.04];
        let mut doc = AcousticWorldDocument::new(Some("old.json".into()));
        doc.version = LEGACY_DOCUMENT_VERSION;
        doc.meshes.push(crate::reference::box_mesh(
            [0.0; 3],
            [1.0; 3],
            crate::MaterialId(0),
        ));
        let stored: [MaterialFloats<'_>; 1] = [(&absorption, 0.3, &transmission)];
        let hash = doc.hash_with(LEGACY_DOCUMENT_VERSION, &stored);
        let mut value = serde_json::to_value(&doc).unwrap();
        let scattering = if tamper { 0.31 } else { 0.3 };
        value["materials"] = serde_json::json!([{
            "absorption": absorption,
            "scattering": scattering,
            "transmission": transmission,
        }]);
        value["content_hash"] = serde_json::json!(hash);
        (value.to_string(), absorption, transmission)
    }

    #[test]
    fn version_one_documents_migrate_to_the_current_bands() {
        let (json, absorption, transmission) = legacy_json(false);
        let doc: AcousticWorldDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(doc.version, DOCUMENT_VERSION);
        assert_eq!(doc.materials[0].absorption, from_legacy_bands(absorption));
        assert_eq!(
            doc.materials[0].transmission,
            from_legacy_bands(transmission)
        );
        // Resealed over the migrated values, so it builds and re-serialises.
        assert_eq!(doc.content_hash, doc.compute_hash());
        doc.build(WorldLimits::default()).unwrap();
        let again: AcousticWorldDocument =
            serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(again, doc);
    }

    #[test]
    fn a_tampered_version_one_document_is_rejected() {
        let (json, _, _) = legacy_json(true);
        let err = serde_json::from_str::<AcousticWorldDocument>(&json).unwrap_err();
        assert!(err.to_string().contains("content hash mismatch"), "{err}");
    }
}
