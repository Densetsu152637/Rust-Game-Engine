use super::*;

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}
fn unit2() -> [f32; 2] {
    [1.0; 2]
}
fn half2() -> [f32; 2] {
    [0.5; 2]
}
fn white() -> [f32; 4] {
    [1.0; 4]
}
fn logical_size() -> [u32; 2] {
    [320, 180]
}
fn ppu() -> f32 {
    16.0
}
fn all_layers() -> u32 {
    u32::MAX
}

/// The `Transform` component: an entity's local position, rotation and scale.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// Position relative to the parent, or to the world without one.
    pub position: [f32; 3],
    /// Rotation quaternion `[x, y, z, w]`; the identity when omitted.
    #[serde(
        default = "identity_rotation",
        skip_serializing_if = "is_identity_rotation"
    )]
    pub rotation: [f32; 4],
    /// Per-axis scale; `[1, 1, 1]` when omitted.
    #[serde(default = "unit_scale", skip_serializing_if = "is_unit_scale")]
    pub scale: [f32; 3],
}
fn identity_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn is_identity_rotation(value: &[f32; 4]) -> bool {
    *value == identity_rotation()
}
fn is_unit_scale(value: &[f32; 3]) -> bool {
    *value == unit_scale()
}
fn unit_scale() -> [f32; 3] {
    [1.0; 3]
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            version: 1,
            position: [0.0; 3],
            rotation: identity_rotation(),
            scale: unit_scale(),
        }
    }
}
/// The `Script` component: the native script attached to an entity.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Script {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// ID of a `script` asset.
    pub asset: String,
}
/// The `MeshRenderer` component: the mesh an entity is drawn with.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeshRenderer {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// ID of a `mesh` asset.
    pub mesh: String,
    /// ID of a `texture` asset, if the mesh is textured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
}
/// The `SpriteRenderer` component: a textured 2D quad, optionally animated.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SpriteRenderer {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// ID of a `texture` asset, or `stream:<name>` for a texture stream registered at runtime
    /// (video, camera feeds). The sprite is not drawn while no stream has that name.
    pub texture: String,
    /// Width and height in world units; both positive.
    #[serde(default = "unit2")]
    pub size: [f32; 2],
    /// Pivot within the sprite, each axis in `0..=1`.
    #[serde(default = "half2")]
    pub pivot: [f32; 2],
    /// RGBA multiplier, each channel in `0..=1`.
    #[serde(default = "white")]
    pub tint: [f32; 4],
    /// Source rectangle `[x, y, width, height]` in texture pixels; the whole texture if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<[u32; 4]>,
    /// Animation frames as texture rectangles `[x, y, width, height]` (at most 4096).
    #[serde(default)]
    pub frames: Vec<[u32; 4]>,
    /// Animation rate in frames per second, `0..=1000`.
    #[serde(default)]
    pub frames_per_second: f32,
    /// Whether the frame animation repeats (`loop` in documents).
    #[serde(default = "yes", rename = "loop")]
    pub looping: bool,
    /// Draw order layer.
    #[serde(default)]
    pub layer: i32,
    /// Whether the sprite is drawn.
    #[serde(default = "yes")]
    pub visible: bool,
}
impl Default for SpriteRenderer {
    fn default() -> Self {
        Self {
            version: 1,
            texture: String::new(),
            size: unit2(),
            pivot: half2(),
            tint: white(),
            source: None,
            frames: vec![],
            frames_per_second: 0.0,
            looping: true,
            layer: 0,
            visible: true,
        }
    }
}
/// The `Camera2D` component: the 2D view. A scene holds at most one.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Camera2D {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// Logical resolution in pixels, each axis in `1..=8192`.
    #[serde(default = "logical_size")]
    pub logical_size: [u32; 2],
    /// Logical pixels per world unit; positive.
    #[serde(default = "ppu")]
    pub pixels_per_unit: f32,
    /// World position the camera looks at.
    #[serde(default)]
    pub center: [f32; 2],
    /// ID of a transformed entity of the same scene that the camera follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<String>,
    /// Whether rendering snaps to the logical pixel grid.
    #[serde(default = "yes")]
    pub pixel_snap: bool,
}
impl Default for Camera2D {
    fn default() -> Self {
        Self {
            version: 1,
            logical_size: logical_size(),
            pixels_per_unit: ppu(),
            center: [0.0; 2],
            follow: None,
            pixel_snap: true,
        }
    }
}
/// The `Collider2D` component: an axis-aligned 2D box collider.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collider2D {
    /// Component schema version; only 1 passes scene validation.
    #[serde(default = "one")]
    pub version: u32,
    /// Box width and height; positive, at most 1e6.
    pub size: [f32; 2],
    /// Offset of the box centre from the entity; each axis within 1e6 in magnitude.
    #[serde(default)]
    pub offset: [f32; 2],
    /// Whether the box is a trigger instead of a solid.
    #[serde(default)]
    pub trigger: bool,
    /// Collision layer bits; non-zero.
    #[serde(default = "one")]
    pub layer: u32,
    /// Mask of the layers this collider interacts with; non-zero.
    #[serde(default = "all_layers")]
    pub mask: u32,
}
/// The authored components of one scene entity. Every field is optional, and `custom` holds
/// project-declared and feature components by namespaced name.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Components {
    /// `Camera3D`: a 3D view; needs a `Transform`.
    #[serde(rename = "Camera3D", default, skip_serializing_if = "Option::is_none")]
    pub camera3d: Option<crate::rendering3d::Camera3D>,
    /// `MeshMaterial`: the surface parameters of the entity's mesh.
    #[serde(
        rename = "MeshMaterial",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub material: Option<crate::rendering3d::MeshMaterial>,
    /// Components declared in the catalog, keyed by namespaced name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom: BTreeMap<String, crate::catalog::CustomValue>,
    /// `EventBindings`: the events the entity reacts to.
    #[serde(
        rename = "EventBindings",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub event_bindings: Option<crate::events::EventBindings>,
    /// `Transform`.
    #[serde(rename = "Transform", default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform>,
    /// `Script`.
    #[serde(rename = "Script", default, skip_serializing_if = "Option::is_none")]
    pub script: Option<Script>,
    /// `MeshRenderer`.
    #[serde(
        rename = "MeshRenderer",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub mesh_renderer: Option<MeshRenderer>,
    /// `MeshLods`: level-of-detail meshes; needs a `MeshRenderer`.
    #[serde(rename = "MeshLods", default, skip_serializing_if = "Option::is_none")]
    pub mesh_lods: Option<crate::rendering3d::MeshLods>,
    /// `HiZOccluder`: marks the mesh as an occluder; needs a `MeshRenderer`.
    #[serde(
        rename = "HiZOccluder",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub hiz_occluder: Option<crate::rendering3d::HiZOccluder>,
    /// `MeshLightmap`: baked lighting; needs a `MeshRenderer`.
    #[serde(
        rename = "MeshLightmap",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub mesh_lightmap: Option<crate::rendering3d::MeshLightmap>,
    /// `LightmapStatic`: marks the mesh or light as static for lightmap baking; needs a
    /// `MeshRenderer` or a light.
    #[serde(
        rename = "LightmapStatic",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub lightmap_static: Option<crate::rendering3d::LightmapStatic>,
    /// `SpriteRenderer`; needs a `Transform`.
    #[serde(
        rename = "SpriteRenderer",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub sprite_renderer: Option<SpriteRenderer>,
    /// `Camera2D`.
    #[serde(rename = "Camera2D", default, skip_serializing_if = "Option::is_none")]
    pub camera_2d: Option<Camera2D>,
    /// `Collider2D`; needs a `Transform`.
    #[serde(
        rename = "Collider2D",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub collider_2d: Option<Collider2D>,
    /// `AreaLight`; needs a `Transform`.
    #[serde(rename = "AreaLight", default, skip_serializing_if = "Option::is_none")]
    pub area_light: Option<crate::lights::AreaLight>,
    /// `DirectionalLight`.
    #[serde(
        rename = "DirectionalLight",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub directional_light: Option<crate::lights::DirectionalLight>,
    /// `PointLight`; needs a `Transform`.
    #[serde(
        rename = "PointLight",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub point_light: Option<crate::lights::PointLight>,
    /// `SpotLight`; needs a `Transform`.
    #[serde(rename = "SpotLight", default, skip_serializing_if = "Option::is_none")]
    pub spot_light: Option<crate::lights::SpotLight>,
    /// `PostProcess`: post-processing settings.
    #[serde(
        rename = "PostProcess",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub post_process: Option<crate::post::PostProcess>,
    /// `PostProcessVolume`: post settings for a region; a non-global one needs a `Transform`.
    #[serde(
        rename = "PostProcessVolume",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub post_process_volume: Option<crate::post::PostProcessVolume>,
    /// `RayTracing` settings.
    #[serde(
        rename = "RayTracing",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub ray_tracing: Option<crate::raytracing::RayTracing>,
    /// `ParticleEmitter`; needs a `Transform`.
    #[serde(
        rename = "ParticleEmitter",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub particle_emitter: Option<crate::particles::ParticleEmitter>,
    /// `FogVolume`; needs a `Transform`.
    #[serde(rename = "FogVolume", default, skip_serializing_if = "Option::is_none")]
    pub fog_volume: Option<crate::rendering3d::FogVolume>,
}
