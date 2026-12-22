//! The extracted 3D render frame handed to the renderer.
use super::{Camera3D, MeshLightmap, MeshMaterial, StreamFrame};
use crate::{
    content::{Mesh, Texture},
    runtime::RenderFrame,
};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct CameraInstance3D {
    pub camera: Camera3D,
    pub world: [[f32; 4]; 4],
}
#[derive(Clone, Debug)]
pub struct MeshDraw3D {
    pub id: String,
    pub mesh: Arc<Mesh>,
    pub texture: Option<Arc<Texture>>,
    pub metallic_roughness_texture: Option<Arc<Texture>>,
    pub normal_texture: Option<Arc<Texture>>,
    pub model: [[f32; 4]; 4],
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
    pub levels: Vec<Arc<Mesh>>,
    pub policy: engine_mesh_lod::ScreenSizeLods,
    pub occluder: bool,
}
#[derive(Clone, Debug)]
pub struct SceneRenderFrame {
    pub sprites: RenderFrame,
    pub camera3d: Option<CameraInstance3D>,
    /// Camera-selected, immutable authored IBL source; absent uses legacy ambient.
    pub indirect: Option<Arc<crate::indirect::IndirectAsset>>,
    /// Applied floating origin matching extracted camera and mesh transforms.
    pub applied_origin: [f64; 3],
    /// Simulated seconds since the runtime started: the scene clock that
    /// time-driven effects (fog wind) read instead of wall time.
    pub scene_time: f64,
    pub meshes: Vec<MeshDraw3D>,
    /// Draw-ID-keyed options, absent for legacy level-zero direct draws.
    pub mesh_options: BTreeMap<String, MeshDrawOptions3D>,
    /// Enabled light components in stable entity ID order.
    pub lights: Vec<crate::lights::LightInstance3D>,
    /// The active camera's `PostProcess`, enabled `PostProcessVolume`s and
    /// referenced LUT files; see [`crate::post::resolve_post`].
    pub post: crate::post::PostFrame,
    /// The active camera's `RayTracing` component.
    pub ray_tracing: Option<crate::raytracing::RayTracing>,
    pub materials2d: BTreeMap<String, MaterialSnapshot>,
    /// Optional authored 2D lighting and only the opted-in draw materials.
    pub lighting2d: Option<LightingFrame2D>,
    /// Texture streams sampled by the draws of this frame.
    pub streams: Vec<StreamFrame>,
}
#[derive(Clone, Debug)]
pub struct MaterialSnapshot {
    pub material: MeshMaterial,
    pub shader: Option<Arc<str>>,
}
#[derive(Clone, Debug)]
pub struct LitMaterialSnapshot2D {
    pub material: MeshMaterial,
    pub shader: Option<Arc<str>>,
    pub metallic_roughness_texture: Option<Arc<Texture>>,
    pub normal_texture: Option<Arc<Texture>>,
}
#[derive(Clone, Debug)]
pub struct LightingFrame2D {
    pub lighting: crate::lighting2d::LightingSnapshot2D,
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
            lights: vec![],
            post: Default::default(),
            ray_tracing: None,
            materials2d: BTreeMap::new(),
            lighting2d: None,
            streams: Vec::new(),
        }
    }
}
