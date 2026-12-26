//! The extracted 3D render frame handed to the renderer.
use super::{Camera3D, FogVolumeInstance3D, MeshLightmap, MeshMaterial, StreamFrame};
use crate::{
    content::{Mesh, Texture},
    runtime::RenderFrame,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The active 3D camera and its world transform.
#[derive(Clone, Debug)]
pub struct CameraInstance3D {
    /// The camera component.
    pub camera: Camera3D,
    /// World transform of the camera entity.
    pub world: [[f32; 4]; 4],
}
/// One mesh draw of a frame.
#[derive(Clone, Debug)]
pub struct MeshDraw3D {
    /// Draw ID.
    pub id: String,
    /// Mesh geometry.
    pub mesh: Arc<Mesh>,
    /// Base color texture.
    pub texture: Option<Arc<Texture>>,
    /// Metallic-roughness texture.
    pub metallic_roughness_texture: Option<Arc<Texture>>,
    /// Normal map.
    pub normal_texture: Option<Arc<Texture>>,
    /// Model matrix.
    pub model: [[f32; 4]; 4],
    /// Material parameters.
    pub material: MeshMaterial,
    /// An asset source snapshot, validated by the renderer before submission.
    /// None selects the built-in lit shader.
    pub shader: Option<Arc<str>>,
    /// Validated lightmap binding against the frame's `indirect` asset.
    pub lightmap: Option<MeshLightmap>,
}
/// Optional authored camera LOD and trusted-depth request for a mesh draw.
/// The first level remains in `MeshDraw3D.mesh`; these are the coarser levels.
#[derive(Clone, Debug)]
pub struct MeshDrawOptions3D {
    /// Coarser LOD meshes.
    pub levels: Vec<Arc<Mesh>>,
    /// Screen-size LOD selection policy.
    pub policy: engine_mesh_lod::ScreenSizeLods,
    /// Whether the draw is requested as a trusted-depth occluder.
    pub occluder: bool,
}
/// Attach to an opaque mesh entity to track presented vertex motion.
#[derive(bevy_ecs::prelude::Component, Clone, Debug, Default)]
pub struct MeshMotion {
    /// Increment on a discontinuity or remapping with identical indices.
    pub revision: u64,
    /// Optional final local-space geometry matching a custom vertex shader.
    /// Supply a matching vertex order and indices for the selected level.
    pub displaced: Option<Arc<Mesh>>,
}

/// A new skin binding or region layout invalidates correspondence even if
/// skipped evaluations restore the same index order before presentation.
#[derive(bevy_ecs::prelude::Component, Debug)]
pub struct MotionTopology(u64);

impl Default for MotionTopology {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Draw-specific motion inputs for native frames and extracted snapshots.
#[derive(Clone, Debug)]
pub struct MotionSnapshot {
    /// Stable until entity replacement, scene change or skin rebind.
    pub owner: u64,
    /// Current optional vertex displacement and user revision.
    pub motion: MeshMotion,
}

impl MotionSnapshot {
    /// Capture the identity of a draw in this world and scene generation.
    pub fn extract(
        world: &bevy_ecs::world::World,
        entity: bevy_ecs::entity::Entity,
        scene: u64,
    ) -> Option<Self> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let motion = world.get::<MeshMotion>(entity)?;
        let topology = world.get::<MotionTopology>(entity).map(|stamp| stamp.0);
        let mut hash = DefaultHasher::new();
        (world.id(), scene, entity, topology).hash(&mut hash);
        Some(Self {
            owner: hash.finish(),
            motion: motion.clone(),
        })
    }
}

/// Everything the renderer needs to draw one frame.
#[derive(Clone, Debug)]
pub struct SceneRenderFrame {
    /// The 2D render frame.
    pub sprites: RenderFrame,
    /// The 3D camera, when the scene has one.
    pub camera3d: Option<CameraInstance3D>,
    /// Camera-selected, immutable authored IBL source; absent uses legacy ambient.
    pub indirect: Option<Arc<crate::indirect::IndirectAsset>>,
    /// Applied floating origin matching extracted camera and mesh transforms.
    pub applied_origin: [f64; 3],
    /// Simulated seconds since the runtime started: the scene clock that
    /// time-driven effects (fog wind) read instead of wall time.
    pub scene_time: f64,
    /// 3D mesh draws.
    pub meshes: Vec<MeshDraw3D>,
    /// Draw-ID-keyed options, absent for legacy level-zero direct draws.
    pub mesh_options: BTreeMap<String, MeshDrawOptions3D>,
    /// Opted-in opaque draws keyed by draw ID. Empty selects rigid motion.
    pub mesh_motion: BTreeMap<String, MotionSnapshot>,
    /// Enabled light components in stable entity ID order.
    pub lights: Vec<crate::lights::LightInstance3D>,
    /// Enabled `FogVolume` components in stable entity ID order.
    pub fog_volumes: Vec<FogVolumeInstance3D>,
    /// The active camera's `PostProcess`, enabled `PostProcessVolume`s and
    /// referenced LUT files; see [`crate::post::resolve_post`].
    pub post: crate::post::PostFrame,
    /// The active camera's `RayTracing` component.
    pub ray_tracing: Option<crate::raytracing::RayTracing>,
    /// 2D material snapshots by ID.
    pub materials2d: BTreeMap<String, MaterialSnapshot>,
    /// Optional authored 2D lighting and only the opted-in draw materials.
    pub lighting2d: Option<LightingFrame2D>,
    /// Texture streams sampled by the draws of this frame.
    pub streams: Vec<StreamFrame>,
}
/// A material and its shader source.
#[derive(Clone, Debug)]
pub struct MaterialSnapshot {
    /// Material parameters.
    pub material: MeshMaterial,
    /// Shader source; `None` selects the built-in shader.
    pub shader: Option<Arc<str>>,
}
/// A lit 2D material with its textures.
#[derive(Clone, Debug)]
pub struct LitMaterialSnapshot2D {
    /// Material parameters.
    pub material: MeshMaterial,
    /// Shader source; `None` selects the built-in shader.
    pub shader: Option<Arc<str>>,
    /// Metallic-roughness texture.
    pub metallic_roughness_texture: Option<Arc<Texture>>,
    /// Normal map.
    pub normal_texture: Option<Arc<Texture>>,
}
/// The 2D lighting of one frame.
#[derive(Clone, Debug)]
pub struct LightingFrame2D {
    /// Ambient, exposure and lights.
    pub lighting: crate::lighting2d::LightingSnapshot2D,
    /// Materials of the draws that opted into lighting.
    pub materials: BTreeMap<String, LitMaterialSnapshot2D>,
}
impl From<RenderFrame> for SceneRenderFrame {
    fn from(sprites: RenderFrame) -> Self {
        Self {
            sprites,
            camera3d: None,
            indirect: None,
            applied_origin: [0.0; 3],
            scene_time: 0.0,
            meshes: vec![],
            mesh_options: BTreeMap::new(),
            mesh_motion: BTreeMap::new(),
            lights: vec![],
            fog_volumes: vec![],
            post: Default::default(),
            ray_tracing: None,
            materials2d: BTreeMap::new(),
            lighting2d: None,
            streams: Vec::new(),
        }
    }
}
