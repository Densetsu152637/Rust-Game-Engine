//! What the baker reads: static geometry, materials, lights and sky in world space.
//!
//! Units: every radiance and irradiance below is already multiplied by the camera exposure.
//! Lights are photometric value x exposure; ambient, cube and unlit colour are already exposed
//! when authored. Lengths are metres, the frame is right-handed with +Y up.

/// Everything a bake depends on besides the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeInput {
    /// Meshes that [`BakeInstance::mesh`] indexes.
    pub meshes: Vec<BakeMesh>,
    /// Textures that [`BakeMaterial`] indexes.
    pub textures: Vec<BakeTexture>,
    /// Static meshes of the scene, sorted by entity ID. Transparent meshes and entities that are
    /// not marked static never enter this list.
    pub instances: Vec<BakeInstance>,
    /// Static lights, sorted by entity ID, then kind.
    pub lights: Vec<BakeLight>,
    /// Light from outside the scene.
    pub sky: Sky,
}

/// A triangle mesh in its local space.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeMesh {
    /// Vertex positions.
    pub positions: Vec<[f32; 3]>,
    /// Empty, or one per vertex. A zero normal means "use the face normal".
    pub normals: Vec<[f32; 3]>,
    /// Texture coordinates of the material, one per vertex.
    pub uv: Vec<[f32; 2]>,
    /// Lightmap coordinates: empty, or one per vertex; v = 0 is the top texel row.
    pub uv2: Vec<[f32; 2]>,
    /// Linear RGB, one per vertex.
    pub colors: Vec<[f32; 3]>,
    /// Three vertex indices per triangle.
    pub indices: Vec<u32>,
}

/// An RGBA8 image, top row first. Sampled nearest and clamped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakeTexture {
    /// Width and height in texels.
    pub size: [u32; 2],
    /// Four bytes per texel.
    pub pixels: Vec<u8>,
}

/// One static mesh in the scene.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeInstance {
    /// Entity ID, for errors and warnings.
    pub entity: String,
    /// Index into [`BakeInput::meshes`].
    pub mesh: usize,
    /// Column-major world matrix.
    pub world_from_local: [[f32; 4]; 4],
    /// Surface of the whole mesh.
    pub material: BakeMaterial,
    /// `None`: occludes and bounces only (custom shader, or `receive: false`).
    pub receiver: Option<BakeReceiver>,
}

/// How an instance receives baked light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeReceiver {
    /// Multiplies [`BakeSettings::texels_per_metre`](crate::BakeSettings::texels_per_metre).
    pub density: f32,
    /// The side of the surface that is baked.
    pub side: BakeSide,
    /// First 8 bytes, little-endian, of the BLAKE3 hash of the entity ID.
    pub seed: u64,
}

/// The side of a surface that a bake lights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BakeSide {
    /// The side of the authored normal, or the winding side without normals.
    #[default]
    Front,
    /// The opposite side.
    Back,
}

/// Surface properties that a bounce needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BakeMaterial {
    /// Linear RGB factor of the base colour.
    pub tint: [f32; 3],
    /// Base colour texture: index into [`BakeInput::textures`]; sRGB encoded.
    pub base_color: Option<usize>,
    /// Metallic factor.
    pub metallic: f32,
    /// Metallic-roughness texture: index into [`BakeInput::textures`]; linear, metallic in blue.
    pub metallic_roughness: Option<usize>,
    /// Emits its base colour and reflects nothing.
    pub unlit: bool,
    /// False: does not block rays to lights.
    pub cast_shadows: bool,
}

/// One static light.
#[derive(Clone, Debug, PartialEq)]
pub struct BakeLight {
    /// Entity ID, for errors and warnings.
    pub entity: String,
    /// Linear colour x photometric value x exposure: lux, candela, or luminance for rectangles
    /// (already halved when two-sided).
    pub intensity: [f32; 3],
    /// Kind, placement and falloff.
    pub shape: BakeLightShape,
    /// Include direct diffuse irradiance on the receiver in addition to reflections.
    pub direct: bool,
    /// The light's `shadows.enabled`. False: nothing blocks this light.
    pub casts_shadows: bool,
}

/// Kind, placement and falloff of a light, in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BakeLightShape {
    /// Parallel light.
    Directional {
        /// Unit direction toward the light.
        toward: [f32; 3],
    },
    /// Light in every direction from a point.
    Point {
        /// Centre.
        position: [f32; 3],
        /// Distance at which the light ends.
        range: f32,
    },
    /// Light within a cone from a point.
    Spot {
        /// Apex of the cone.
        position: [f32; 3],
        /// Unit direction of travel.
        direction: [f32; 3],
        /// Distance at which the light ends.
        range: f32,
        /// Cosine of the angle from the axis up to which the light is full.
        cos_inner: f32,
        /// Cosine of the angle from the axis at which the light ends.
        cos_outer: f32,
    },
    /// Light from a rectangular area.
    Rectangle {
        /// Centre.
        center: [f32; 3],
        /// Unit axis along which the rectangle emits.
        direction: [f32; 3],
        /// Unit axis of the first half size, perpendicular to `direction`.
        tangent: [f32; 3],
        /// Half extents along `tangent` and along the axis perpendicular to both.
        half_size: [f32; 2],
        /// Distance at which the light ends.
        range: f32,
        /// Whether it also emits against `direction`.
        two_sided: bool,
    },
}

/// Light that arrives from outside the scene.
#[derive(Clone, Debug, PartialEq)]
pub enum Sky {
    /// No sky in the map: `sky: realtime`.
    None,
    /// The same linear RGB radiance from every direction.
    Constant([f32; 3]),
    /// A cube map.
    Cube {
        /// Edge length of a face in texels.
        edge: u32,
        /// Linear RGB, `edge * edge` texels per face: +X, -X, +Y, -Y, +Z, -Z; top row first; face
        /// axes of `docs/rendering-indirect.md`.
        faces: [Vec<[f32; 3]>; 6],
        /// Unit quaternion (x, y, z, w) as in `EnvironmentLightingAsset::rotation`; world-to-cube
        /// directions use its inverse.
        rotation: [f32; 4],
        /// Factor on every texel.
        intensity: f32,
    },
}
