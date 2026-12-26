//! What the steps of a project bake exchange, and the records on disk.
use super::error::LightmapToolError;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Result type of the lightmap tools.
pub type Result<T> = std::result::Result<T, LightmapToolError>;

/// What to bake.
#[derive(Clone, Debug, Default)]
pub struct CollectRequest {
    /// Project-relative scene path; the startup scene when absent.
    pub scene: Option<PathBuf>,
    /// Entity ID of the camera whose exposure, ambient and atmosphere the bake uses; the first
    /// active one by ID when absent.
    pub camera: Option<String>,
    /// Quality and layout.
    pub settings: engine_lightmap::BakeSettings,
}

/// A file as it was when the bake read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// Where the file is.
    pub path: PathBuf,
    /// BLAKE3 hash of its bytes, in hex.
    pub hash: String,
}

/// A scene ready to bake, and what publishing needs to know about it.
#[derive(Clone, Debug)]
pub struct CollectedScene {
    /// Geometry, materials, lights and sky.
    pub input: engine_lightmap::BakeInput,
    /// The settings of the request.
    pub settings: engine_lightmap::BakeSettings,
    /// BLAKE3 hash, in hex, of the authored values and settings that the result depends on.
    pub input_hash: String,
    /// The scene file.
    pub scene: SourceFile,
    /// The project manifest.
    pub manifest: SourceFile,
    /// The asset that receives the lightmaps.
    pub target: BakeTarget,
    /// Every Camera3D that has no asset and must be pointed at the target.
    pub cameras_to_set: Vec<String>,
    /// Exposure that the light values were multiplied by.
    pub exposure: f32,
    /// Most texels that all maps together may have.
    pub texel_budget: u64,
    /// Problems that do not stop a bake.
    pub warnings: Vec<ToolWarning>,
}

/// The `indirect` asset that receives the lightmaps.
#[derive(Clone, Debug)]
pub enum BakeTarget {
    /// The one asset that the cameras of the scene name.
    Existing {
        /// Asset ID.
        asset: String,
        /// Its descriptor file.
        descriptor: SourceFile,
    },
    /// The ID and project-relative path to create.
    New {
        /// Asset ID.
        asset: String,
        /// Path of the descriptor.
        path: PathBuf,
    },
}

/// A problem that does not stop a bake but can make the result look wrong.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ToolWarning {
    /// Lights whose shadows are off also pass through walls in the bake.
    LightsWithoutShadows {
        /// Entity IDs of the lights.
        lights: Vec<String>,
    },
    /// Static meshes and lights over 10 km from the world origin on an axis, where positions are
    /// rounded to about 1 mm or more. Directional lights are not listed: their position is unused.
    FarFromOrigin {
        /// Entity IDs, sorted.
        entities: Vec<String>,
    },
    /// Another camera of the scene shows the maps with a wrong brightness.
    CameraExposureDiffers {
        /// Entity ID of the camera.
        camera: String,
        /// Its exposure.
        exposure: f32,
    },
    /// Another camera of the scene has an atmosphere, or an altitude in it, that would give other
    /// maps. An atmosphere of only one of the two counts.
    CameraAtmosphereDiffers {
        /// Entity ID of the camera.
        camera: String,
    },
    /// The diffuse coefficients of the global environment do not match its cube.
    EnvironmentMismatch {
        /// ID of the `indirect` asset.
        asset: String,
        /// Largest relative difference over the six axes, above 0.05.
        relative: f32,
    },
    /// A coarser level uses its second UV set differently from level 0.
    LodMismatch {
        /// Entity ID of the mesh.
        entity: String,
        /// The level.
        level: usize,
    },
    /// The camera enables screen-space or ray-traced GI, which replaces the baked light.
    ScreenGiReplacesLightmap {
        /// Entity ID of the camera.
        camera: String,
    },
    /// An old payload was left in place.
    FileNotDeleted {
        /// The file.
        path: PathBuf,
    },
    /// A warning of the plan or of the bake.
    Bake(engine_lightmap::BakeWarning),
}

/// How the lightmaps of a scene relate to its current content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BakeState {
    /// No record, no maps and no bindings.
    Missing,
    /// The outputs match the record and the inputs are unchanged.
    Fresh,
    /// The outputs match the record, but the inputs changed.
    Stale,
    /// A publish was interrupted, or an output differs from the record.
    Incomplete,
    /// Maps or bindings that no record lists.
    Supplied,
}

/// `bake.json`: what the last finished bake wrote; `bake.pending.json` is a [`PendingRecord`].
/// Unknown fields are rejected. Its content is untrusted.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakeRecord {
    /// Record format; 1.
    pub version: u32,
    /// Name and version of the baker.
    pub baker: String,
    /// Project-relative path of the scene.
    pub scene: PathBuf,
    /// ID of the `indirect` asset.
    pub asset: String,
    /// Whether the bake created that asset.
    pub created_asset: bool,
    /// [`CollectedScene::input_hash`] of the bake.
    pub input_hash: String,
    /// Exposure baked into the maps.
    pub exposure: f32,
    /// [`BakeStats::noise`](engine_lightmap::BakeStats::noise) of the bake.
    pub noise: f32,
    /// The maps, in lightmap order.
    pub payloads: Vec<PayloadRecord>,
    /// Entity ID to its `MeshLightmap`.
    pub bindings: BTreeMap<String, serde_json::Value>,
    /// Every Camera3D to its asset.
    pub cameras: BTreeMap<String, String>,
    /// Which direct lights this bake replaces in the scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_lights: Option<engine_project::rendering3d::BakedLights>,
    /// State before the first bake; a rebake carries it over.
    pub prior: PriorState,
}

/// One map file.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadRecord {
    /// File name within the directory of the scene. Its extension, `rgb9e5` or in earlier bakes
    /// `rgb32f`, is the format of the map.
    pub file: String,
    /// Width and height in texels.
    pub size: [u32; 2],
    /// BLAKE3 hash of its bytes, in hex.
    pub hash: String,
}

/// What `clear` restores. An absent value means that the field was absent.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriorState {
    /// The `lightmaps` array of the descriptor.
    pub lightmaps: Option<serde_json::Value>,
    /// Entity ID to its former `MeshLightmap`.
    pub bindings: BTreeMap<String, Option<serde_json::Value>>,
    /// Camera entity ID to its former asset.
    pub cameras: BTreeMap<String, Option<String>>,
}

/// `bake.pending.json`: exists while a publish or a clear runs, and after a crash.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingRecord {
    /// The last finished bake.
    pub old: Option<BakeRecord>,
    /// Interrupted attempts since then, oldest first; at most 8.
    pub abandoned: Vec<BakeRecord>,
    /// The bake being published. Absent while clearing.
    pub new: Option<BakeRecord>,
}

/// How to publish or clear.
#[derive(Clone, Copy, Debug, Default)]
pub struct PublishOptions {
    /// Replace maps and bindings that this tool did not bake.
    pub replace_supplied: bool,
    /// Test hook, like `persistence::FailureInjection`: fails at the step.
    #[doc(hidden)]
    pub fault: Option<(PublishStep, FaultKind)>,
}

/// The steps of a publish, in order. A clear uses the same names in its own order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishStep {
    /// Writes the pending record.
    Pending,
    /// Writes the new maps.
    Payloads,
    /// Replaces the descriptor.
    Descriptor,
    /// Replaces the manifest.
    Manifest,
    /// Replaces the scene.
    Scene,
    /// Puts back the bindings that had no map before the descriptor. Only a clear has this step.
    Bindings,
    /// Writes `bake.json`.
    Record,
    /// Deletes maps that are no longer listed.
    Delete,
    /// Deletes the pending record.
    Finish,
}

/// How an injected fault ends a publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// Returns through rollback.
    Error,
    /// Returns at once and leaves the files as they are.
    Crash,
}

/// The result of a publish.
#[derive(Clone, Debug)]
pub struct PublishReport {
    /// The record that was written.
    pub record: BakeRecord,
    /// Problems that did not stop the publish.
    pub warnings: Vec<ToolWarning>,
}

/// What [`run()`](super::run()) should do.
#[derive(Clone, Debug, Default)]
pub struct RunRequest {
    /// What to bake.
    pub collect: CollectRequest,
    /// Bake even when the state is [`BakeState::Fresh`].
    pub force: bool,
    /// Replace maps and bindings that this tool did not bake.
    pub replace_supplied: bool,
}

/// The result of [`run()`](super::run()).
#[derive(Clone, Debug)]
pub struct RunReport {
    /// The state found.
    pub state_before: BakeState,
    /// Whether a bake ran and was published.
    pub baked: bool,
    /// The record of the scene, when it has one.
    pub record: Option<BakeRecord>,
    /// Counts of the bake, when one ran.
    pub stats: Option<engine_lightmap::BakeStats>,
    /// Entity IDs of the cameras that were pointed at the asset.
    pub cameras_set: Vec<String>,
    /// All warnings of the steps.
    pub warnings: Vec<ToolWarning>,
}
