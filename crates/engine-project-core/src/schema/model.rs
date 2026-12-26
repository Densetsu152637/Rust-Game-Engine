use super::*;

/// One entity of a scene document.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SceneEntity {
    /// Persistent ID, unique within the scene.
    pub id: String,
    /// Display name.
    pub name: String,
    /// ID of the parent entity; both need a `Transform`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The entity's components.
    pub components: Components,
}
/// A scene document.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Scene schema version; only 1 is supported.
    pub schema: u32,
    /// Scene ID (`scene_id` in documents).
    #[serde(rename = "scene_id")]
    pub id: String,
    /// Direct lighting published with the scene, removed by lightmap clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_lights: Option<crate::rendering3d::BakedLights>,
    /// The entities of the scene, at most 65536.
    pub entities: Vec<SceneEntity>,
    /// The project-relative path the scene was loaded from; not part of the document.
    #[serde(skip)]
    pub source: PathBuf,
}
/// One asset declared by the project manifest.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    /// Asset ID; project IDs never start with `@`.
    pub id: String,
    /// Path relative to the project root.
    pub path: PathBuf,
    /// Asset kind, such as `mesh`, `texture` or `scene`.
    pub kind: String,
}
/// A loaded project: the manifest, its declared assets and the startup scene.
#[derive(Clone, Debug)]
pub struct Project {
    /// The built-in and project-declared custom components.
    pub component_catalog: crate::catalog::ComponentCatalog,
    /// Host functions graph scripts may call, from the `scriptFunctions` file.
    pub script_functions: Vec<crate::scripting::functions::ScriptFunctionDecl>,
    /// Project schema version.
    pub schema: u32,
    /// Project name.
    pub name: String,
    /// Canonical directory of the manifest.
    pub root: PathBuf,
    /// Canonical path of the manifest file.
    pub manifest: PathBuf,
    /// The startup scene's path relative to the root.
    pub startup_scene: PathBuf,
    /// The game's Cargo manifest, relative to the root (`Cargo.toml` when the manifest names none).
    pub rust_manifest: PathBuf,
    /// Declared assets by ID.
    pub assets: BTreeMap<String, Asset>,
    /// The manifest's `inputActions`, action name to key.
    pub input_actions: BTreeMap<String, String>,
    /// `inputBindings` merged with `inputActions` for the actions it does not bind.
    pub input_bindings: BindingMap,
    /// The loaded startup scene.
    pub scene: Scene,
    /// Optional Steam settings; plain data, parsed whether or not Steam is compiled in.
    pub steam: Option<SteamManifest>,
    /// The `threading` block: task-pool thread affinity (default `auto`) and the render thread
    /// (default off).
    pub threading: ThreadingManifest,
    /// Extra read-only content roots (mods); empty unless a host registers some. Shared by
    /// every clone of the project.
    pub content_roots: crate::content_roots::ContentRoots,
}
/// The `steam` manifest block. Unknown keys are rejected.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SteamManifest {
    /// Steam App ID, non-zero.
    pub app_id: u32,
    /// Whether Steam Cloud save sync is wanted (used by a later stage).
    #[serde(default)]
    pub cloud: bool,
    /// When true, the game exits with code 4 if Steam is not available.
    #[serde(default)]
    pub required: bool,
    /// Rich presence defaults set once Steam is ready (at most 20 keys; keys up to
    /// 64 bytes, values up to 256 bytes, no NUL).
    #[serde(default)]
    pub rich_presence: BTreeMap<String, String>,
}
/// The `threading` manifest block. Unknown keys are rejected. See `docs/threading.md`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ThreadingManifest {
    /// Project default for the task-pool thread affinity; the player's
    /// `engine.threadAffinity` setting overrides it. Applied at start-up.
    #[serde(default)]
    pub affinity: crate::threading::AffinityMode,
    /// Present windowed runs on a render thread that overlaps the next redraw's simulation, for
    /// about one refresh more input delay. `false`, the default, is left out when written. The
    /// host reads it at start-up; the desktop runner's `ENGINE_PIPELINED` variable overrides it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub render_thread: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    #[serde(default, rename = "componentSchemas")]
    pub(super) component_schemas: Option<PathBuf>,
    #[serde(default, rename = "scriptFunctions")]
    pub(super) script_functions: Option<PathBuf>,
    pub(super) schema: u32,
    pub(super) name: String,
    pub(super) startup_scene: PathBuf,
    pub(super) assets: Vec<Asset>,
    #[serde(default)]
    pub(super) rust: Option<RustConfig>,
    #[serde(default, rename = "inputActions")]
    pub(super) input_actions: BTreeMap<String, String>,
    #[serde(default, rename = "inputBindings")]
    pub(super) input_bindings: BindingMap,
    #[serde(default)]
    pub(super) steam: Option<SteamManifest>,
    #[serde(default)]
    pub(super) threading: ThreadingManifest,
}
/// The manifest's `rust` block.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RustConfig {
    /// Path of the game's Cargo manifest, relative to the project root.
    pub manifest: PathBuf,
}
