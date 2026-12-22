use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// BLAKE3 content digest, independent of mtime and absolute checkout location.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CacheFingerprint(pub [u8; 32]);

/// A file the import read.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedDependency {
    /// Canonical path relative to the project root.
    pub path: PathBuf,
    /// Digest of the file's content.
    pub fingerprint: CacheFingerprint,
    /// File size in bytes.
    pub byte_len: usize,
}

/// Everything imported from one glTF document. Indices refer to the vectors of this struct.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedScene {
    /// All nodes, in document order.
    pub nodes: Vec<ImportedNode>,
    /// Morph targets and weights.
    #[serde(default)]
    pub morphs: ImportedMorphs,
    /// Roots of each glTF scene, preserving scene index order.
    pub scenes: Vec<Vec<usize>>,
    /// Index into [`scenes`](Self::scenes) of the document's default scene.
    pub default_scene: Option<usize>,
    /// All meshes.
    pub meshes: Vec<ImportedMesh>,
    /// All materials.
    pub materials: Vec<ImportedMaterial>,
    /// All decoded images.
    pub images: Vec<ImportedImage>,
    /// All image and sampler pairs.
    pub textures: Vec<ImportedTexture>,
    /// All skins.
    pub skins: Vec<ImportedSkin>,
    /// All animation clips.
    pub clips: Vec<ImportedClip>,
    /// The source and every external file read, sorted by path.
    pub dependencies: Vec<ImportedDependency>,
    /// Digest of the importer version and all dependencies.
    pub fingerprint: CacheFingerprint,
}
/// One node of the hierarchy.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedNode {
    /// Authored name.
    pub name: Option<String>,
    /// Parent node index.
    pub parent: Option<usize>,
    /// Child node indices.
    pub children: Vec<usize>,
    /// Local transform, decomposed.
    pub transform: ImportedTransform,
    /// Original column-major local matrix (retains matrix-form source precision).
    pub matrix: [[f32; 4]; 4],
    /// Mesh index.
    pub mesh: Option<usize>,
    /// Skin index.
    pub skin: Option<usize>,
}
/// A local translation, rotation and scale.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ImportedTransform {
    /// Translation.
    pub translation: [f32; 3],
    /// Quaternion in x/y/z/w order.
    pub rotation: [f32; 4],
    /// Per-axis scale.
    pub scale: [f32; 3],
}
/// A named group of primitives.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedMesh {
    /// Authored name.
    pub name: Option<String>,
    /// The parts of the mesh, one per material assignment.
    pub primitives: Vec<ImportedPrimitive>,
}
/// One triangle list with a material.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedPrimitive {
    /// Vertex data.
    pub vertices: Vec<ImportedVertex>,
    /// Triangle-list indices. Nonindexed primitives receive sequential indices.
    pub indices: Vec<u32>,
    /// None means glTF's implicit default material.
    pub material: Option<usize>,
}
/// One vertex; optional attributes are absent when the source has none.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ImportedVertex {
    /// Position.
    pub position: [f32; 3],
    /// Normal.
    pub normal: Option<[f32; 3]>,
    /// Tangent, with the bitangent sign in `w`.
    pub tangent: Option<[f32; 4]>,
    /// First texture coordinate set.
    pub uv0: Option<[f32; 2]>,
    /// Second texture coordinate set.
    pub uv1: Option<[f32; 2]>,
    /// RGBA vertex color.
    pub color: Option<[f32; 4]>,
    /// Joint indices into the skin's [`joints`](ImportedSkin::joints).
    pub joints: Option<[u16; 4]>,
    /// Weight of each joint.
    pub weights: Option<[f32; 4]>,
}
/// A material's use of a texture.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct TextureReference {
    /// Texture index.
    pub texture: usize,
    /// Texture coordinate set to sample with.
    pub tex_coord: u32,
}
/// A metallic-roughness material.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedMaterial {
    /// Authored name.
    pub name: Option<String>,
    /// RGBA base color factor.
    pub base_color: [f32; 4],
    /// Base color texture.
    pub base_color_texture: Option<TextureReference>,
    /// Metallic factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
    /// Combined metallic-roughness texture.
    pub metallic_roughness_texture: Option<TextureReference>,
    /// Tangent-space normal map.
    pub normal_texture: Option<TextureReference>,
    /// Normal map strength.
    pub normal_scale: f32,
    /// Occlusion map.
    pub occlusion_texture: Option<TextureReference>,
    /// Occlusion map strength.
    pub occlusion_strength: f32,
    /// RGB emissive factor.
    pub emissive: [f32; 3],
    /// Emissive texture.
    pub emissive_texture: Option<TextureReference>,
    /// How alpha is used.
    pub alpha_mode: AlphaMode,
    /// Threshold for [`AlphaMode::Mask`].
    pub alpha_cutoff: f32,
    /// Whether back faces are drawn.
    pub double_sided: bool,
}
/// How a material uses alpha. The set is the one glTF defines.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaMode {
    /// Alpha is ignored.
    Opaque,
    /// Pixels below the cutoff are discarded.
    Mask,
    /// Alpha blending.
    Blend,
}
/// A decoded image.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedImage {
    /// Authored name.
    pub name: Option<String>,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// PNG decoded to RGBA8, in source color space; adapters choose sRGB usage.
    pub rgba8: Vec<u8>,
}
/// An image and how to sample it.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedTexture {
    /// Image index.
    pub image: usize,
    /// glTF/OpenGL sampler constants, None leaves the filter unspecified.
    pub mag_filter: Option<u32>,
    /// Minification filter.
    pub min_filter: Option<u32>,
    /// Wrap mode along `s`.
    pub wrap_s: u32,
    /// Wrap mode along `t`.
    pub wrap_t: u32,
}
/// A joint palette.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedSkin {
    /// Authored name.
    pub name: Option<String>,
    /// Node indices, in skin-palette order (not necessarily hierarchy order).
    pub joints: Vec<usize>,
    /// One column-major matrix per joint.
    pub inverse_bind_matrices: Vec<[[f32; 4]; 4]>,
    /// Root node of the skeleton, when authored.
    pub skeleton: Option<usize>,
}
/// One animation.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedClip {
    /// Authored name.
    pub name: Option<String>,
    /// Time of the last key in seconds.
    pub duration: f32,
    /// Animated node properties.
    pub channels: Vec<ImportedChannel>,
}
/// How values change between keys. The set is the one glTF defines.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    /// Holds the previous key.
    Step,
    /// Linear between keys; spherical for rotations.
    Linear,
    /// Cubic Hermite spline with tangents.
    CubicSpline,
}
/// Keys for one property of one node.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedChannel {
    /// Animated node index.
    pub target_node: usize,
    /// Interpolation between keys.
    pub interpolation: Interpolation,
    /// Key times in seconds, strictly increasing.
    pub times: Vec<f32>,
    /// CubicSpline contains incoming tangent, value, outgoing tangent per key.
    pub values: ChannelValues,
}
/// Key values, by animated property. The set is the one glTF defines.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum ChannelValues {
    /// Translations.
    Translation(Vec<[f32; 3]>),
    /// Quaternions in x/y/z/w order.
    Rotation(Vec<[f32; 4]>),
    /// Per-axis scales.
    Scale(Vec<[f32; 3]>),
    /// Flat target weights per key (incoming/value/outgoing groups for cubic).
    Weights(Vec<f32>),
}

/// Morph data is separate from shared base geometry and TRS skeleton animation.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ImportedMorphs {
    /// Primitives that have morph targets.
    pub primitives: Vec<ImportedMorphPrimitive>,
    /// Weight overrides by node index.
    pub node_weights: std::collections::BTreeMap<usize, Vec<f32>>,
}
/// The morph targets of one primitive.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedMorphPrimitive {
    /// Mesh index.
    pub mesh: usize,
    /// Primitive index within the mesh.
    pub primitive: usize,
    /// Default weight of each target.
    pub weights: Vec<f32>,
    /// The targets.
    pub targets: Vec<ImportedMorphTarget>,
}
/// Per-vertex deltas of one morph target.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ImportedMorphTarget {
    /// Position deltas.
    pub positions: Option<Vec<[f32; 3]>>,
    /// Normal deltas.
    pub normals: Option<Vec<[f32; 3]>>,
    /// Preserved for future tangent-frame render layouts; current renderer derives tangents.
    pub tangents: Option<Vec<[f32; 3]>>,
}

impl ImportedScene {
    /// Validate sidecars even for authored model JSON that bypasses glTF import.
    ///
    ///
    /// # Errors
    /// A short message naming the first failed check: a budget, an index outside the model,
    /// a count mismatch or a non-finite value.
    pub fn validate_morphs(&self) -> Result<(), &'static str> {
        let mut seen = std::collections::BTreeSet::new();
        let mut mesh_counts = std::collections::BTreeMap::new();
        let mut elements = 0usize;
        let mut target_total = 0usize;
        if self.morphs.node_weights.len() > 100_000 {
            return Err("morph node budget exceeded");
        }
        for morph in &self.morphs.primitives {
            target_total = target_total
                .checked_add(morph.targets.len())
                .ok_or("morph target count overflow")?;
            if target_total > 100_000 {
                return Err("morph target budget exceeded");
            }
            let source = self
                .meshes
                .get(morph.mesh)
                .and_then(|m| m.primitives.get(morph.primitive))
                .ok_or("morph primitive outside model")?;
            if !seen.insert((morph.mesh, morph.primitive))
                || morph.targets.is_empty()
                || morph.targets.len() > 256
                || morph.weights.len() != morph.targets.len()
                || morph.weights.iter().any(|v| !v.is_finite())
            {
                return Err("invalid morph targets or defaults");
            }
            if mesh_counts
                .insert(morph.mesh, morph.targets.len())
                .is_some_and(|n| n != morph.targets.len())
            {
                return Err("inconsistent mesh morph target counts");
            }
            for target in &morph.targets {
                if target.positions.is_none()
                    && target.normals.is_none()
                    && target.tangents.is_none()
                {
                    return Err("empty morph target");
                }
                if target.normals.is_some() && source.vertices.iter().any(|v| v.normal.is_none()) {
                    return Err("morph normal requires base normals");
                }
                if target.tangents.is_some() && source.vertices.iter().any(|v| v.tangent.is_none())
                {
                    return Err("morph tangent requires base tangents");
                }
                for deltas in [&target.positions, &target.normals, &target.tangents]
                    .into_iter()
                    .flatten()
                {
                    elements = elements
                        .checked_add(deltas.len())
                        .ok_or("morph budget overflow")?;
                    if elements > 1_000_000
                        || deltas.len() != source.vertices.len()
                        || deltas.iter().flatten().any(|v| !v.is_finite())
                    {
                        return Err("invalid or over-budget morph deltas");
                    }
                }
            }
        }
        for (&node, weights) in &self.morphs.node_weights {
            let mesh = self
                .nodes
                .get(node)
                .and_then(|n| n.mesh)
                .ok_or("morph node outside model")?;
            let width = mesh_counts.get(&mesh).ok_or("morph node has no targets")?;
            if weights.len() != *width || weights.iter().any(|v| !v.is_finite()) {
                return Err("invalid node morph defaults");
            }
        }
        for (mesh_index, mesh) in self.meshes.iter().enumerate() {
            if mesh_counts.contains_key(&mesh_index)
                && (0..mesh.primitives.len()).any(|p| !seen.contains(&(mesh_index, p)))
            {
                return Err("inconsistent mesh morph target counts");
            }
        }
        Ok(())
    }
}
