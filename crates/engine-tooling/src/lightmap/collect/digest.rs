//! The input hash: BLAKE3 over the authored values that change a bake, and over nothing else.
//!
//! Values enter in a fixed order, sorted by entity ID, each list and string with its length in
//! front. Numbers are little-endian; a float enters as its bits, with -0 made 0. Authored
//! transforms enter instead of world matrices, so the hash does not depend on the arithmetic of
//! the platform. On a root with a valid `engine.AbsolutePosition` its position enters in place of
//! the one in the `Transform`: the engine overwrites that one when it inserts the component, and
//! `collect` does the same, by the same rule ([`absolute_position`]), before it resolves the world
//! matrices. Every other `Transform` position enters. Asset IDs, mesh indices and texture indices
//! do not enter, only the content they lead to.
//!
//! An atmosphere enters with its settings, the altitude of the camera and the authored suns, not with
//! the sky that they give. The altitude is the one derived value: the height of the camera's world
//! matrix, rounded to 1 mm (`atmosphere.rs`). Suns of the sky need not be static; of those, only what
//! turns them enters.
use super::material::Content;
use super::{Entities, StaticLight, StaticMesh};
use crate::lightmap::atmosphere::SceneAir;
use engine_lightmap::{BakeInstance, BakeMesh, BakeSettings, BakeTexture, Sky, SkyMode};
use engine_project::lights::{AreaLight, DirectionalLight, PointLight, SceneLight, SpotLight};
use engine_project::rendering3d::{LightmapSide, LightmapStatic, MeshMaterial};
use engine_project::world::coordinates::{ABSOLUTE_POSITION_NAME, AbsolutePosition};
use engine_project::{SceneEntity, Transform};
use serde::Deserialize;

/// The version of the baker. A change of it, or of the first number, makes every bake stale.
const BAKER: &str = concat!("1 engine-lightmap ", env!("CARGO_PKG_VERSION"));

/// Bytes collected before the hasher gets them: a large mesh has millions of 4-byte writes.
const BUFFER_BYTES: usize = 64 * 1024;

/// BLAKE3 with typed writes.
struct Digest {
    hasher: blake3::Hasher,
    pending: Vec<u8>,
}

impl Digest {
    fn new(domain: &str) -> Self {
        let mut digest = Self {
            hasher: blake3::Hasher::new(),
            pending: Vec::new(),
        };
        digest.text(domain);
        digest
    }
    fn bytes(&mut self, bytes: &[u8]) {
        if self.pending.len() + bytes.len() > BUFFER_BYTES {
            self.hasher.update(&self.pending);
            self.pending.clear();
        }
        if bytes.len() > BUFFER_BYTES {
            self.hasher.update(bytes);
        } else {
            self.pending.extend_from_slice(bytes);
        }
    }
    fn number(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }
    fn length(&mut self, value: usize) {
        self.number(value as u64);
    }
    fn flag(&mut self, value: bool) {
        self.bytes(&[u8::from(value)]);
    }
    fn text(&mut self, value: &str) {
        self.length(value.len());
        self.bytes(value.as_bytes());
    }
    fn floats(&mut self, values: &[f32]) {
        for value in values {
            // -0 and 0 are the same number and give the same bake.
            let bits = if *value == 0.0 { 0 } else { value.to_bits() };
            self.bytes(&bits.to_le_bytes());
        }
    }
    fn doubles(&mut self, values: &[f64]) {
        for value in values {
            let bits = if *value == 0.0 { 0 } else { value.to_bits() };
            self.number(bits);
        }
    }
    /// A list of vectors with its length.
    fn vectors<const N: usize>(&mut self, values: &[[f32; N]]) {
        self.length(values.len());
        self.floats(values.as_flattened());
    }
    /// The digest of a texture that may be absent.
    fn content(&mut self, value: Option<&blake3::Hash>) {
        self.flag(value.is_some());
        if let Some(hash) = value {
            self.bytes(hash.as_bytes());
        }
    }
    fn finish(mut self) -> blake3::Hash {
        self.hasher.update(&self.pending);
        self.hasher.finalize()
    }
}

/// The hash of everything the baker reads from a mesh.
pub(super) fn mesh(mesh: &BakeMesh) -> blake3::Hash {
    let BakeMesh {
        positions,
        normals,
        uv,
        uv2,
        colors,
        indices,
    } = mesh;
    let mut digest = Digest::new("mesh");
    digest.vectors(positions);
    digest.vectors(normals);
    digest.vectors(uv);
    digest.vectors(uv2);
    digest.vectors(colors);
    digest.length(indices.len());
    for index in indices {
        digest.bytes(&index.to_le_bytes());
    }
    digest.finish()
}

/// The hash of the decoded texels, so that a texture that is only stored differently is the same.
pub(super) fn texture(texture: &BakeTexture) -> blake3::Hash {
    let BakeTexture { size, pixels } = texture;
    let mut digest = Digest::new("texture");
    digest.number(size[0].into());
    digest.number(size[1].into());
    digest.bytes(pixels);
    digest.finish()
}

/// The seed of a receiver: the first 8 bytes, little-endian, of the BLAKE3 hash of its entity ID.
pub(super) fn seed(entity: &str) -> u64 {
    let hash = blake3::hash(entity.as_bytes());
    let [a, b, c, d, e, f, g, h, ..] = *hash.as_bytes();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

/// Everything that the input hash covers.
pub(super) struct Hashed<'a> {
    pub(super) settings: &'a BakeSettings,
    pub(super) exposure: f32,
    /// The sky without an atmosphere; its values are authored ones.
    pub(super) sky: &'a Sky,
    pub(super) air: &'a SceneAir<'a>,
    pub(super) entities: &'a Entities<'a>,
    pub(super) meshes: &'a [StaticMesh<'a>],
    /// The bake instances of `meshes`, in the same order.
    pub(super) instances: &'a [BakeInstance],
    pub(super) content: &'a Content<'a>,
    pub(super) lights: &'a [StaticLight<'a>],
}

impl Hashed<'_> {
    /// The input hash in hex.
    pub(super) fn input_hash(&self) -> String {
        let mut digest = Digest::new("lightmap-input");
        digest.text(BAKER);
        settings(&mut digest, self.settings);
        digest.floats(&[self.exposure]);
        sky(&mut digest, self.sky);
        digest.length(self.meshes.len());
        for (mesh, instance) in self.meshes.iter().zip(self.instances) {
            self.mesh(&mut digest, mesh, instance);
        }
        digest.length(self.lights.len());
        for light in self.lights {
            digest.text(light.entity);
            self.placement(&mut digest, light.entity);
            scene_light(&mut digest, &light.light);
        }
        self.air(&mut digest);
        // Preserve existing hashes for scenes with only indirect lights.
        for light in self.lights.iter().filter(|light| light.direct) {
            digest.text(light.entity);
        }
        digest.finish().to_hex().to_string()
    }

    /// The settings of the atmosphere, and the suns that it applies to. Nothing at all when it does
    /// not change the bake, so such a scene has the hash that it has without one.
    fn air(&self, digest: &mut Digest) {
        let inputs = self.air.inputs();
        if inputs.is_empty() {
            return;
        }
        digest.text("atmosphere");
        digest.length(inputs.len());
        digest.floats(&inputs);
        let suns = self.air.sky_suns();
        digest.length(suns.len());
        for sun in suns {
            let DirectionalLight {
                version: _,
                enabled: _,
                color,
                lux,
                shadows: _,
            } = sun.authored;
            digest.floats(color);
            digest.floats(&[*lux]);
            self.orientation(digest, sun.entity);
        }
        // Which of the static lights are suns depends on the other directional lights.
        for light in self.lights {
            digest.flag(
                matches!(light.light, SceneLight::Directional(_))
                    && self.air.attenuates(light.entity),
            );
        }
    }

    /// The authored transforms that turn an entity. Rotations and scales of its ancestors count,
    /// positions do not. An entity without a `Transform` is not turned at all.
    fn orientation(&self, digest: &mut Digest, entity: &str) {
        let lineage = self.entities.lineage(entity);
        for transform in lineage.map_while(|entity| entity.components.transform.as_ref()) {
            digest.flag(true);
            digest.floats(&transform.rotation);
            digest.floats(&transform.scale);
        }
        digest.flag(false);
    }

    fn mesh(&self, digest: &mut Digest, mesh: &StaticMesh<'_>, instance: &BakeInstance) {
        digest.text(&mesh.entity.id);
        self.placement(digest, &mesh.entity.id);
        digest.content(self.content.mesh_hash(instance.mesh));
        material(digest, mesh.material);
        let texture = |index: Option<usize>| self.content.texture_hash(index?);
        digest.content(texture(instance.material.base_color));
        digest.content(texture(instance.material.metallic_roughness));
        // Whether a custom shader keeps the mesh from receiving is part of this flag.
        digest.flag(instance.receiver.is_some());
        if instance.receiver.is_some() {
            receiver(digest, mesh.mark);
        }
    }

    /// The authored transforms of an entity and its ancestors, without the IDs of the ancestors.
    fn placement(&self, digest: &mut Digest, entity: &str) {
        for entity in self.entities.lineage(entity) {
            let Some(transform) = &entity.components.transform else {
                continue;
            };
            let Transform {
                version: _,
                position,
                rotation,
                scale,
            } = transform;
            digest.flag(true);
            let absolute = absolute_position(entity);
            digest.flag(absolute.is_some());
            match absolute {
                Some(absolute) => digest.doubles(&absolute),
                None => digest.floats(position),
            }
            digest.floats(rotation);
            digest.floats(scale);
        }
        digest.flag(false);
    }
}

/// The absolute position that replaces the one in the `Transform`, for the hash and for the world
/// matrices: only a valid one, and only on a root, as in the insert hook of the component
/// (`absolute_inserted` in `engine-project-core/src/world/coordinates/component.rs`).
pub(super) fn absolute_position(entity: &SceneEntity) -> Option<[f64; 3]> {
    if entity.parent.is_some() {
        return None;
    }
    let value = entity.components.custom.get(ABSOLUTE_POSITION_NAME)?;
    let absolute = AbsolutePosition::deserialize(&value.data).ok()?;
    absolute.check().ok()?;
    Some(absolute.position)
}

fn settings(digest: &mut Digest, settings: &BakeSettings) {
    let BakeSettings {
        texels_per_metre,
        samples,
        bounces,
        max_edge,
        padding,
        sky,
        seed,
        denoise,
        seams,
    } = settings;
    digest.floats(&[*texels_per_metre]);
    for number in [samples, bounces, max_edge, padding] {
        digest.number(u64::from(*number));
    }
    digest.number(match sky {
        SkyMode::Baked => 0,
        SkyMode::Realtime => 1,
    });
    digest.number(*seed);
    digest.flag(*denoise);
    digest.flag(*seams);
}

fn sky(digest: &mut Digest, sky: &Sky) {
    match sky {
        Sky::None => digest.number(0),
        Sky::Constant(radiance) => {
            digest.number(1);
            digest.floats(radiance);
        }
        Sky::Cube {
            edge,
            faces,
            rotation,
            intensity,
        } => {
            digest.number(2);
            digest.number(u64::from(*edge));
            for face in faces {
                digest.vectors(face);
            }
            digest.floats(rotation);
            digest.floats(&[*intensity]);
        }
    }
}

/// The parts of the material that a bounce or a shadow ray sees. The textures follow by content;
/// a transparent mesh is not in the bake at all.
fn material(digest: &mut Digest, material: &MeshMaterial) {
    let MeshMaterial {
        version: _,
        shader: _,
        texture: _,
        metallic_roughness_texture: _,
        normal_texture: _,
        normal_scale: _,
        subsurface: _, // Direct lighting only.
        tint: [red, green, blue, _],
        unlit,
        transparent: _,
        metallic,
        roughness: _,
        cast_shadows,
        receive_shadows: _,
    } = material;
    digest.floats(&[*red, *green, *blue, *metallic]);
    digest.flag(*unlit);
    digest.flag(*cast_shadows);
}

fn receiver(digest: &mut Digest, mark: &LightmapStatic) {
    let LightmapStatic {
        bake: _,
        version: _,
        density,
        // The caller writes whether the mesh receives.
        receive: _,
        side,
    } = mark;
    digest.floats(&[*density]);
    digest.flag(match side {
        LightmapSide::Front => false,
        LightmapSide::Back => true,
    });
}

/// One enabled light. Of its shadow settings only the switch matters to a bake.
fn scene_light(digest: &mut Digest, light: &SceneLight) {
    match light {
        SceneLight::Directional(DirectionalLight {
            version: _,
            enabled: _,
            color,
            lux,
            shadows,
        }) => {
            digest.number(0);
            digest.floats(color);
            digest.floats(&[*lux]);
            digest.flag(shadows.enabled);
        }
        SceneLight::Point(PointLight {
            version: _,
            enabled: _,
            color,
            lumens,
            range,
            shadows,
        }) => {
            digest.number(1);
            digest.floats(color);
            digest.floats(&[*lumens, *range]);
            digest.flag(shadows.enabled);
        }
        SceneLight::Spot(SpotLight {
            version: _,
            enabled: _,
            color,
            lumens,
            range,
            inner_angle_radians,
            outer_angle_radians,
            shadows,
        }) => {
            digest.number(2);
            digest.floats(color);
            digest.floats(&[*lumens, *range, *inner_angle_radians, *outer_angle_radians]);
            digest.flag(shadows.enabled);
        }
        SceneLight::Area(AreaLight {
            version: _,
            enabled: _,
            color,
            lumens,
            range,
            width,
            height,
            two_sided,
            shadows,
        }) => {
            digest.number(3);
            digest.floats(color);
            digest.floats(&[*lumens, *range, *width, *height]);
            digest.flag(*two_sided);
            digest.flag(shadows.enabled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(write: impl Fn(&mut Digest)) -> blake3::Hash {
        let mut digest = Digest::new("test");
        write(&mut digest);
        digest.finish()
    }

    #[test]
    fn negative_zero_is_zero_and_neighbouring_floats_differ() {
        let hash = |value: f32| of(|digest| digest.floats(&[value]));
        assert_eq!(hash(0.0), hash(-0.0));
        assert_ne!(hash(1.0), hash(-1.0));
        assert_ne!(hash(1.0), hash(1.0f32.next_up()));
        let hash = |value: f64| of(|digest| digest.doubles(&[value]));
        assert_eq!(hash(0.0), hash(-0.0));
        assert_ne!(hash(1.0), hash(1.0f64.next_up()));
    }

    #[test]
    fn list_borders_are_part_of_the_hash() {
        let texts = |a: &str, b: &str| {
            of(|digest| {
                digest.text(a);
                digest.text(b);
            })
        };
        assert_ne!(texts("ab", "c"), texts("a", "bc"));
        let lists = |a: &[[f32; 1]], b: &[[f32; 1]]| {
            of(|digest| {
                digest.vectors(a);
                digest.vectors(b);
            })
        };
        assert_ne!(lists(&[[1.0], [2.0]], &[]), lists(&[[1.0]], &[[2.0]]));
    }

    /// Pins the bytes, so that a platform with other arithmetic or byte order would fail.
    #[test]
    fn numbers_are_little_endian() {
        let mut expected = blake3::Hasher::new();
        expected.update(&[4, 0, 0, 0, 0, 0, 0, 0]);
        expected.update(b"test");
        expected.update(&[1, 2, 0, 0, 0, 0, 0, 0]);
        expected.update(&[0, 0, 0x80, 0x3f]);
        let hash = of(|digest| {
            digest.number(0x201);
            digest.floats(&[1.0]);
        });
        assert_eq!(hash, expected.finalize());
    }

    #[test]
    fn a_seed_is_the_start_of_the_hash_of_the_entity_id() {
        // BLAKE3 of the empty string starts with af 13 49 b9 f5 f9 a1 a6.
        assert_eq!(seed(""), 0xa6a1_f9f5_b949_13af);
        assert_ne!(seed("floor"), seed("wall"));
    }

    #[test]
    fn a_mesh_hash_covers_every_list() {
        let base = BakeMesh {
            positions: vec![[1.0, 2.0, 3.0]],
            normals: vec![[0.0, 1.0, 0.0]],
            uv: vec![[0.25, 0.5]],
            uv2: vec![[0.5, 0.75]],
            colors: vec![[1.0; 3]],
            indices: vec![0, 0, 0],
        };
        let edits: [fn(&mut BakeMesh); 6] = [
            |m| m.positions[0][2] = 4.0,
            |m| m.normals[0][0] = 0.5,
            |m| m.uv[0][1] = 0.0,
            |m| m.uv2[0][0] = 0.0,
            |m| m.colors[0][1] = 0.0,
            |m| m.indices[1] = 1,
        ];
        for (index, edit) in edits.into_iter().enumerate() {
            let mut changed = base.clone();
            edit(&mut changed);
            assert_ne!(mesh(&base), mesh(&changed), "edit {index}");
        }
    }
}
