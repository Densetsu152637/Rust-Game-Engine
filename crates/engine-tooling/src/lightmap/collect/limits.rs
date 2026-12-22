//! Limits of a bake, checked before the bake input is built, and bounded reads of the
//! `indirect` descriptors of a project.
//!
//! The project loader (`load_indirect_assets` in `engine-project-core/src/indirect.rs`) opens
//! every payload, so it fails on a project without its baked maps. This reader applies the same
//! limits to the descriptors, takes the payload sizes from them, and opens only the faces that
//! the bake uses.
use crate::lightmap::publish::files::BAKED_FORMAT;
use crate::lightmap::{Result, SourceFile};
use engine_lightmap::LightmapError;
use engine_project::indirect::{
    EnvironmentLightingAsset, IndirectProbeAsset, LightmapFormat, MAX_INDIRECT_BYTES, MAX_LIGHTMAPS,
};
use engine_project::schema::read_bounded;
use engine_project::{Error, Project, confined_file};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Largest manifest or scene file; the limit of the project loader.
pub(super) const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
/// Most static meshes with a region of their own.
const MAX_RECEIVERS: u64 = 4096;
/// Most triangles over all static meshes, counted once per instance.
const MAX_TRIANGLES: u64 = 4_000_000;
/// Most static lights.
const MAX_LIGHTS: u64 = 1024;
/// Most bytes of decoded textures, each counted once.
const MAX_TEXTURE_BYTES: u64 = 1024 * 1024 * 1024;
/// Largest texture file; the limit of `load_texture`.
const MAX_TEXTURE_FILE_BYTES: u64 = 128 * 1024 * 1024;

// The limits of `engine-project-core/src/indirect.rs`.
const MAX_DESCRIPTOR_BYTES: u64 = 1024 * 1024;
const MAX_DESCRIPTORS_BYTES: u64 = 16 * MAX_DESCRIPTOR_BYTES;
const MAX_EDGE: u32 = 256;
const MAX_ENVIRONMENTS: usize = 17;
const MAX_LIGHTMAP_EDGE: u32 = 2048;
const MAX_PROBES: usize = 16;
const MAX_HALF: f32 = 65_504.0;
const MAX_FILES: usize = 4096;
/// Room that the native set keeps for its BRDF table.
const LUT_BYTES: u64 = 64 * 64 * 8;
/// Bytes of an RGB32F texel of a cube face.
const FACE_TEXEL_BYTES: u64 = 12;

fn check(what: &'static str, value: u64, max: u64) -> Result<()> {
    if value > max {
        return Err(LightmapError::Limit { what, value, max }.into());
    }
    Ok(())
}

pub(super) fn check_receivers(count: usize) -> Result<()> {
    check("static receivers", count as u64, MAX_RECEIVERS)
}
pub(super) fn check_lights(count: usize) -> Result<()> {
    check("static lights", count as u64, MAX_LIGHTS)
}
pub(super) fn check_triangles(count: u64) -> Result<()> {
    check("static triangles", count, MAX_TRIANGLES)
}
pub(super) fn check_texture_bytes(bytes: u64) -> Result<()> {
    check("decoded texture bytes", bytes, MAX_TEXTURE_BYTES)
}

/// The hash of the file at `path`, with at most `limit` bytes, and those bytes.
///
/// # Errors
/// Returns `project.file.too_large` for a longer file, and the I/O error.
pub(super) fn read_source(path: PathBuf, limit: u64) -> Result<(SourceFile, Vec<u8>)> {
    let bytes = read_bounded(&path, limit)?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    Ok((SourceFile { path, hash }, bytes))
}

/// The decoded size, as RGBA8, that the header of a texture file declares, without decoding it.
/// A header that cannot be read counts as 0: the texture loader reports it.
///
/// # Errors
/// Returns the error of a file that cannot be read or is over the limit of the texture loader.
pub(super) fn declared_texture_bytes(path: &Path) -> Result<u64> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .map_err(Error::from)?
        .take(24)
        .read_to_end(&mut head)
        .map_err(Error::from)?;
    let size = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        png_size(&head)
    } else {
        ppm_size(&read_bounded(path, MAX_TEXTURE_FILE_BYTES)?)
    };
    let [width, height] = size.unwrap_or_default().map(u64::from);
    Ok(width.saturating_mul(height).saturating_mul(4))
}

/// Width and height of the `IHDR` chunk, which has to come first.
fn png_size(head: &[u8]) -> Option<[u32; 2]> {
    let number = |at: usize| {
        let bytes = head.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    };
    Some([number(16)?, number(20)?])
}

/// Width and height of a PPM P3 file, read as the texture loader reads them.
fn ppm_size(bytes: &[u8]) -> Option<[u32; 2]> {
    let mut tokens = std::str::from_utf8(bytes)
        .ok()?
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace);
    if tokens.next() != Some("P3") {
        return None;
    }
    let mut number = || tokens.next()?.parse::<u32>().ok();
    Some([number()?, number()?])
}

fn invalid(asset: &str, message: impl std::fmt::Display) -> Error {
    Error::new("asset.indirect.invalid", format!("{asset}: {message}"))
}

/// The version-1 `indirect` descriptor, as in `engine-project-core/src/indirect.rs`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    version: u32,
    #[serde(default)]
    environments: Vec<Environment>,
    global: Option<EnvironmentLightingAsset>,
    #[serde(default)]
    probes: Vec<IndirectProbeAsset>,
    #[serde(default)]
    lightmaps: Vec<Map>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    size: [u32; 2],
    path: PathBuf,
    #[serde(default)]
    format: LightmapFormat,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Environment {
    edge: u32,
    diffuse: [[f32; 3]; 9],
    mips: Vec<[PathBuf; 6]>,
}

/// The largest mip of the global environment of a set, and how it is applied.
pub(super) struct GlobalEnvironment {
    pub(super) edge: u32,
    pub(super) faces: [Vec<[f32; 3]>; 6],
    pub(super) lighting: EnvironmentLightingAsset,
    /// The coefficients that the renderer uses for diffuse light.
    pub(super) diffuse: [[f32; 3]; 9],
}

/// A checked descriptor. Its payloads may be missing.
pub(super) struct IndirectSet {
    pub(super) file: SourceFile,
    descriptor: Descriptor,
    map_bytes: u64,
    environment_bytes: u64,
}

impl IndirectSet {
    pub(super) fn has_probes(&self) -> bool {
        !self.descriptor.probes.is_empty()
    }

    /// Reads the global environment of the set, if it has one.
    ///
    /// # Errors
    /// Returns the confinement or I/O error of a face, `project.file.too_large` or
    /// `asset.indirect.invalid` when its length is wrong, and `asset.indirect.invalid` when a
    /// value is not finite or outside 0..=65504.
    pub(super) fn global(&self, root: &Path) -> Result<Option<GlobalEnvironment>> {
        let Some(lighting) = &self.descriptor.global else {
            return Ok(None);
        };
        // Both exist: `check_descriptor` checked the index and the mips.
        let Some(environment) = self.descriptor.environments.get(lighting.environment) else {
            return Ok(None);
        };
        let Some(paths) = environment.mips.first() else {
            return Ok(None);
        };
        let mut faces: [Vec<[f32; 3]>; 6] = Default::default();
        for (face, path) in faces.iter_mut().zip(paths) {
            *face = read_face(root, path, environment.edge)?;
        }
        Ok(Some(GlobalEnvironment {
            edge: environment.edge,
            faces,
            lighting: lighting.clone(),
            diffuse: environment.diffuse,
        }))
    }
}

/// Every `indirect` asset of a project.
pub(super) struct IndirectSets(BTreeMap<String, IndirectSet>);

impl IndirectSets {
    /// Reads and checks the descriptors of `project`. Only environments that the bake uses are
    /// opened later; no other payload has to exist.
    ///
    /// # Errors
    /// Returns `asset.indirect.invalid` when a descriptor breaks a rule or a limit of the
    /// project loader, `project.path.outside_root` for a payload path that leaves the project,
    /// and the errors of reading and parsing the file.
    pub(super) fn read(project: &Project) -> Result<Self> {
        let mut sets = BTreeMap::new();
        let mut descriptor_bytes = 0u64;
        let mut files = 0usize;
        for asset in project.assets.values().filter(|a| a.kind == "indirect") {
            let path = project.resolve_asset(&asset.id)?;
            let (file, bytes) = read_source(path, MAX_DESCRIPTOR_BYTES)?;
            descriptor_bytes += bytes.len() as u64;
            if descriptor_bytes > MAX_DESCRIPTORS_BYTES {
                return Err(invalid(&asset.id, "indirect descriptors exceed 16 MiB").into());
            }
            let descriptor: Descriptor = serde_json::from_slice(&bytes).map_err(Error::from)?;
            check_descriptor(&asset.id, &descriptor)?;
            files += descriptor.lightmaps.len()
                + descriptor
                    .environments
                    .iter()
                    .map(|environment| 6 * environment.mips.len())
                    .sum::<usize>();
            if files > MAX_FILES {
                let message = "indirect assets reference more than 4096 face and lightmap files";
                return Err(invalid(&asset.id, message).into());
            }
            let set = IndirectSet {
                file,
                map_bytes: map_bytes(&descriptor),
                environment_bytes: environment_bytes(&descriptor),
                descriptor,
            };
            sets.insert(asset.id.clone(), set);
        }
        Ok(Self(sets))
    }

    pub(super) fn get(&self, asset: &str) -> Option<&IndirectSet> {
        self.0.get(asset)
    }

    /// Most texels that the new maps may have in the format that a bake writes: the native 128 MiB
    /// less the BRDF table and all other indirect data of the project. The maps of `target` do not
    /// count, because the bake replaces them.
    ///
    /// # Errors
    /// Returns `asset.indirect.invalid` when the data that stays is over the budget by itself.
    pub(super) fn texel_budget(&self, target: Option<&str>) -> Result<u64> {
        let mut total = 0u64;
        for (id, set) in &self.0 {
            let maps = if target == Some(id.as_str()) {
                0
            } else {
                set.map_bytes
            };
            let bytes = set.environment_bytes + maps;
            total += bytes;
            if bytes + LUT_BYTES > MAX_INDIRECT_BYTES || total > MAX_INDIRECT_BYTES {
                return Err(invalid(id, "indirect project payloads exceed 128 MiB").into());
            }
        }
        Ok(MAX_INDIRECT_BYTES.saturating_sub(LUT_BYTES + total) / BAKED_FORMAT.texel_bytes())
    }
}

// The checked limits keep these sums small: at most 8 maps of 2048 texels and 17 cubes of 256.
fn map_bytes(descriptor: &Descriptor) -> u64 {
    descriptor
        .lightmaps
        .iter()
        .map(|map| u64::from(map.size[0]) * u64::from(map.size[1]) * map.format.texel_bytes())
        .sum()
}
fn environment_bytes(descriptor: &Descriptor) -> u64 {
    descriptor
        .environments
        .iter()
        .flat_map(|environment| (0..=environment.edge.ilog2()).map(|mip| environment.edge >> mip))
        .map(|edge| 6 * u64::from(edge) * u64::from(edge) * FACE_TEXEL_BYTES)
        .sum()
}

/// The rules of the project loader, except that payloads may be missing.
fn check_descriptor(asset: &str, descriptor: &Descriptor) -> Result<()> {
    let environments = descriptor.environments.len();
    if descriptor.version != 1
        || environments > MAX_ENVIRONMENTS
        || descriptor.probes.len() > MAX_PROBES
        || descriptor.lightmaps.len() > MAX_LIGHTMAPS
    {
        let message = "version must be 1, with at most 17 environments, 16 probes and 8 lightmaps";
        return Err(invalid(asset, message).into());
    }
    if descriptor.global.is_none()
        && descriptor.probes.is_empty()
        && descriptor.lightmaps.is_empty()
    {
        let message = "indirect set needs a global environment, a local probe or a lightmap";
        return Err(invalid(asset, message).into());
    }
    if descriptor
        .global
        .as_ref()
        .is_some_and(|global| !lighting_ok(global, environments))
    {
        return Err(invalid(asset, "invalid global environment lighting").into());
    }
    let mut ids = BTreeSet::new();
    for probe in &descriptor.probes {
        if !ids.insert(&probe.id) || !probe_ok(probe, environments) {
            return Err(invalid(asset, format!("invalid indirect probe {}", probe.id)).into());
        }
    }
    for environment in &descriptor.environments {
        if !environment_ok(environment) {
            let message = "invalid indirect environment dimensions, mips or diffuse coefficients";
            return Err(invalid(asset, message).into());
        }
        environment
            .mips
            .iter()
            .flatten()
            .try_for_each(|path| check_relative(path))?;
    }
    for map in &descriptor.lightmaps {
        if !map
            .size
            .iter()
            .all(|edge| (1..=MAX_LIGHTMAP_EDGE).contains(edge))
        {
            let message = format!(
                "lightmap {:?} dimensions must be 1..={MAX_LIGHTMAP_EDGE}",
                map.path
            );
            return Err(invalid(asset, message).into());
        }
        check_relative(&map.path)?;
    }
    Ok(())
}

fn environment_ok(environment: &Environment) -> bool {
    (1..=MAX_EDGE).contains(&environment.edge)
        && environment.edge.is_power_of_two()
        && environment.mips.len() == environment.edge.ilog2() as usize + 1
        && environment
            .diffuse
            .as_flattened()
            .iter()
            .all(|value| value.is_finite() && value.abs() <= MAX_HALF)
}

fn lighting_ok(lighting: &EnvironmentLightingAsset, environments: usize) -> bool {
    let norm = lighting.rotation.iter().map(|v| v * v).sum::<f32>();
    lighting.environment < environments
        && lighting.rotation.iter().all(|v| v.is_finite())
        && (norm - 1.0).abs() <= 1e-3
        && (0.0..=1000.0).contains(&lighting.intensity)
}

fn probe_ok(probe: &IndirectProbeAsset, environments: usize) -> bool {
    let sizes = |values: &[f32; 3]| values.iter().all(|v| *v > 0.0 && *v <= 1e6);
    let smallest = probe
        .half_extents
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min);
    !probe.id.is_empty()
        && probe.id.len() <= 64
        && lighting_ok(&probe.lighting, environments)
        && probe
            .position_absolute
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 1e12)
        && sizes(&probe.scale)
        && probe.scale.iter().map(|v| f64::from(*v)).product::<f64>() > 1e-8
        && sizes(&probe.half_extents)
        && (0.0..=smallest).contains(&probe.blend_distance)
}

/// The part of [`confined_file`] that works without the file: nothing opens the path, but one
/// that would leave the project is refused as the loader refuses it.
fn check_relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(Error::new(
            "project.path.outside_root",
            "Expected a project-relative path without parent traversal",
        )
        .at(path, "")
        .into());
    }
    Ok(())
}

/// The little-endian RGB32F texels of one cube face.
fn read_face(root: &Path, path: &Path, edge: u32) -> Result<Vec<[f32; 3]>> {
    let expected = u64::from(edge) * u64::from(edge) * FACE_TEXEL_BYTES;
    let bytes = read_bounded(&confined_file(root, path)?, expected)?;
    let bad = |message: String| Error::new("asset.indirect.invalid", message).at(path, "");
    if bytes.len() as u64 != expected {
        return Err(bad(format!("indirect face needs exactly {expected} bytes")).into());
    }
    let values: Vec<f32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect();
    if !values.iter().all(|value| (0.0..=MAX_HALF).contains(value)) {
        return Err(bad("nonfinite or out-of-range radiance".to_owned()).into());
    }
    Ok(values.as_chunks::<3>().0.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(json: serde_json::Value) -> Descriptor {
        serde_json::from_value(json).unwrap()
    }
    fn environment(edge: u32) -> serde_json::Value {
        let mips = vec![["face"; 6]; edge.ilog2() as usize + 1];
        let diffuse = [[0.0; 3]; 9];
        serde_json::json!({"edge": edge, "diffuse": diffuse, "mips": mips})
    }
    fn set(json: serde_json::Value) -> IndirectSet {
        let descriptor = descriptor(json);
        check_descriptor("set", &descriptor).unwrap();
        IndirectSet {
            file: SourceFile {
                path: PathBuf::new(),
                hash: String::new(),
            },
            map_bytes: map_bytes(&descriptor),
            environment_bytes: environment_bytes(&descriptor),
            descriptor,
        }
    }

    #[test]
    fn each_limit_admits_its_value_and_refuses_the_next() {
        type Check = fn(u64) -> Result<()>;
        let limits: [(Check, u64); 4] = [
            (|n| check_receivers(n as usize), 4096),
            (|n| check_lights(n as usize), 1024),
            (check_triangles, 4_000_000),
            (check_texture_bytes, 1 << 30),
        ];
        for (check, max) in limits {
            check(max).unwrap();
            let error = check(max + 1).unwrap_err();
            assert_eq!(error.code(), "lightmap.limit", "{error}");
        }
    }

    #[test]
    fn the_budget_ignores_replaced_maps_and_keeps_the_table() {
        let maps = serde_json::json!({
            "version": 1,
            "lightmaps": [{"size": [1024, 512], "path": "a"},
                {"size": [2048, 1024], "path": "b", "format": "rgb9e5"}],
        });
        let sky = serde_json::json!({
            "version": 1,
            "environments": [environment(4)],
            "global": {"environment": 0, "rotation": [0, 0, 0, 1], "intensity": 1},
        });
        let sets = IndirectSets(BTreeMap::from([
            ("maps".to_owned(), set(maps)),
            ("sky".to_owned(), set(sky)),
        ]));
        // 128 MiB = 134217728 bytes, less 32768 for the table and 6 (16 + 4 + 1) x 12 = 1512
        // bytes for the cube: 134183448 / 4, because a bake writes RGB9E5.
        assert_eq!(sets.texel_budget(Some("maps")).unwrap(), 33_545_862);
        // The RGB32F map takes the bytes of three new texels for each of its 524288 texels, the
        // RGB9E5 one those of one for each of its 2097152.
        for target in [None, Some("sky")] {
            assert_eq!(
                sets.texel_budget(target).unwrap(),
                33_545_862 - 3 * 524_288 - 2_097_152
            );
        }
        let empty = IndirectSets(BTreeMap::new());
        assert_eq!(empty.texel_budget(None).unwrap(), 33_546_240);
    }

    #[test]
    fn data_that_stays_must_fit_by_itself() {
        // Two maps of 2048 x 2048 take 96 MiB, three take 144 MiB.
        let maps = |count: usize| {
            let map = serde_json::json!({"size": [2048, 2048], "path": "a"});
            set(serde_json::json!({"version": 1, "lightmaps": vec![map; count]}))
        };
        let sets = IndirectSets(BTreeMap::from([
            ("a".to_owned(), maps(2)),
            ("b".to_owned(), maps(3)),
        ]));
        assert!(sets.texel_budget(Some("b")).is_ok());
        for target in [None, Some("a")] {
            let error = sets.texel_budget(target).unwrap_err();
            assert_eq!(error.code(), "asset.indirect.invalid");
        }
        // Eight RGB9E5 maps of 2048 x 2048 are 128 MiB, which leaves no room for the table.
        let packed = |count: usize| {
            let map = serde_json::json!({"size": [2048, 2048], "path": "a", "format": "rgb9e5"});
            let set = set(serde_json::json!({"version": 1, "lightmaps": vec![map; count]}));
            IndirectSets(BTreeMap::from([("a".to_owned(), set)]))
        };
        assert_eq!(packed(7).texel_budget(None).unwrap(), 2048 * 2048 - 8192);
        assert!(packed(8).texel_budget(None).is_err());
    }

    #[test]
    fn an_unknown_map_format_is_refused_by_name() {
        let json = serde_json::json!({
            "version": 1, "lightmaps": [{"size": [1, 1], "path": "a", "format": "rgb10a2"}],
        });
        let error = serde_json::from_value::<Descriptor>(json).err().unwrap();
        assert!(error.to_string().contains("rgb10a2"), "{error}");
        assert!(error.to_string().contains("rgb9e5"), "{error}");
    }

    #[test]
    fn descriptors_follow_the_rules_of_the_loader() {
        let global = |rotation: [f32; 4], intensity: f32, index: usize| serde_json::json!({"environment": index, "rotation": rotation, "intensity": intensity});
        let unit = [0.0, 0.0, 0.0, 1.0];
        let map = |size: [u32; 2], path: &str| serde_json::json!({"version": 1, "lightmaps": [{"size": size, "path": path}]});
        let mut short = environment(4);
        short["mips"].as_array_mut().unwrap().pop();
        let sky = |environment: serde_json::Value, global: serde_json::Value| serde_json::json!({"version": 1, "environments": [environment], "global": global});
        let mut odd = environment(4);
        odd["edge"] = 3.into();
        let cases = [
            (serde_json::json!({"version": 1}), "asset.indirect.invalid"),
            (
                serde_json::json!({"version": 2, "lightmaps": []}),
                "asset.indirect.invalid",
            ),
            (map([0, 1], "a"), "asset.indirect.invalid"),
            (map([1, 2049], "a"), "asset.indirect.invalid"),
            (map([1, 1], ""), "project.path.outside_root"),
            (map([1, 1], "../a"), "project.path.outside_root"),
            (map([1, 1], "/a"), "project.path.outside_root"),
            (
                sky(environment(512), global(unit, 1.0, 0)),
                "asset.indirect.invalid",
            ),
            (sky(odd, global(unit, 1.0, 0)), "asset.indirect.invalid"),
            (sky(short, global(unit, 1.0, 0)), "asset.indirect.invalid"),
            (
                sky(environment(4), global(unit, 1.0, 1)),
                "asset.indirect.invalid",
            ),
            (
                sky(environment(4), global([0.5; 4].map(|v| v * 1.1), 1.0, 0)),
                "asset.indirect.invalid",
            ),
            (
                sky(environment(4), global(unit, 1001.0, 0)),
                "asset.indirect.invalid",
            ),
        ];
        for (json, code) in cases {
            let error = check_descriptor("set", &descriptor(json.clone())).unwrap_err();
            assert_eq!(error.code(), code, "{json}");
        }
        check_descriptor(
            "set",
            &descriptor(sky(environment(4), global(unit, 1.0, 0))),
        )
        .unwrap();
    }

    #[test]
    fn a_header_gives_the_decoded_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(300u32.to_be_bytes());
        png.extend(20u32.to_be_bytes());
        assert_eq!(png_size(&png), Some([300, 20]));
        assert_eq!(png_size(&png[..23]), None);
        assert_eq!(ppm_size(b"P3 # comment\n3\n4 255\n"), Some([3, 4]));
        for bad in [&b"P6 3 4"[..], b"P3 3", b"P3 -1 2", b"", b"\xff\xfe"] {
            assert_eq!(ppm_size(bad), None);
        }
    }
}
