//! Reads a scene into a bake input and its hash.
use super::atmosphere::{SceneAir, Sun, authored_suns};
use super::error::LightmapToolError;
use super::types::{BakeTarget, CollectRequest, CollectedScene, Result, SourceFile, ToolWarning};
use engine_lightmap::{
    BakeInput, BakeInstance, BakeLight, BakeReceiver, BakeSide, LightmapError, Sky, SkyMode,
};
use engine_project::lights::{DirectionalLight, SceneLight};
use engine_project::rendering3d::{
    LightmapSide, LightmapStatic, MeshMaterial, STREAM_TEXTURE_PREFIX,
};
use engine_project::world::coordinates::WorldOrigin;
use engine_project::{
    Components, Error, MeshRenderer, Project, Runtime, Scene, SceneEntity, confined_file,
    load_scene, world_transform,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

mod camera;
mod digest;
mod light;
mod limits;
mod material;

pub(super) use camera::cube_direction;
use camera::{SceneCameras, baked_sky};
use limits::{IndirectSet, IndirectSets};
use material::{Content, LodFit};

/// A column-major world matrix.
type Matrix = [[f32; 4]; 4];

/// Components that change the shape of the entity's mesh, or replace it, at runtime. They are read
/// from the scene: the `GeometryOverride` that they lead to exists only in a running game, never in
/// the runtime of [`world_matrices`].
const SHAPE_CHANGING: [&str; 11] = [
    "engine.SkinBinding",
    "engine.MorphWeights",
    "engine.MorphPlayer",
    "engine.Cloth",
    "engine.SoftBody",
    "engine.FluidVolume",
    "engine.Destructible3D",
    "engine.Terrain",
    "engine.Foliage",
    "engine.WaterBody",
    "engine.Tilemap",
];
/// Components that move their entity, besides a physics body that is not fixed.
const MOVING: [&str; 6] = [
    "engine.CharacterController2D",
    "engine.CharacterController3D",
    "engine.Vehicle3D",
    "engine.Ragdoll",
    "engine.NavigationAgent",
    "engine.CrowdAgent",
];
/// Components that move the entities named in their `bindings`, or their own without any.
const ANIMATING: [&str; 2] = ["engine.AnimationPlayer", "engine.AnimationGraphPlayer"];
/// Components that move the entities named in a list of parts, as component, list and field.
const PART_MOVING: [(&str, &str, &str); 2] = [
    ("engine.Ragdoll", "bones", "bone"),
    ("engine.Vehicle3D", "wheels", "entity"),
];
const BODIES: [&str; 2] = ["engine.PhysicsBody2D", "engine.PhysicsBody3D"];
/// Moves the entities that the tracks of its timeline name.
const SEQUENCE: &str = "engine.SequencePlayer";
/// The network places, moves and removes its entity, unless its authority is `server`.
const REPLICA: &str = "engine.NetworkReplica";

/// Largest distance in metres from the world origin on an axis without a warning. The spacing of
/// `f32` values is just under 1 mm there.
const MAX_PRECISE_POSITION: f32 = 10_000.0;

/// The material of a mesh without a `MeshMaterial`, as in the renderer.
static DEFAULT_MATERIAL: LazyLock<MeshMaterial> = LazyLock::new(MeshMaterial::default);

/// Reads the scene of `request` from the project at `manifest`. It hashes the source files before
/// it reads them, and works when baked payloads are missing.
///
/// Only entities with a `LightmapStatic` enter the result. The paths of the [`SourceFile`]s are
/// absolute and canonical. The target is the `indirect` asset that the cameras name. When none
/// names one it is the asset that an earlier bake of this scene added to the manifest, if there
/// is such an asset, and otherwise a new one.
///
/// With an active atmosphere on the primary camera the sky is that of the atmosphere on top of the
/// ambient light, unless the target has a global environment or the camera turns
/// `engine.atmosphere.lighting` off. The suns are the first four enabled directional lights of
/// the scene, static or not. The static ones among them get the light that the air leaves of them
/// at the altitude of the camera. A camera whose atmosphere would change the bake gives a
/// [`ToolWarning::CameraAtmosphereDiffers`].
///
/// The input hash covers the authored values that the bake depends on, not names, unmarked
/// entities, the maps that the bake replaces or settings that only change the rendering. Unmarked
/// suns of a baked sky are the exception.
///
/// A valid `engine.AbsolutePosition` places its entity as in the running game with the world origin
/// at zero: it replaces the position of the `Transform`, in the matrices and in the hash. World
/// positions are `f32`, so far from the origin the bake rounds them: to about 8 mm at 100 km and
/// 6 cm at 1000 km. A game with `engine.LargeWorld` moves its origin and keeps those positions
/// exact, so there the maps can be off by the rounding. Static entities over 10 km from the origin
/// give a [`ToolWarning::FarFromOrigin`].
///
/// An entity counts as movable when it or an ancestor has a physics body that is not fixed, a
/// component that moves its entity (such as a character controller or a remote network replica),
/// or is named by a component anywhere in the scene that moves it: the target of an animation or
/// animation graph player, of a track of an `engine.SequencePlayer` timeline, a bone of a ragdoll
/// or the wheel visual of a vehicle. Motion by scripts or native systems is not detected: do not
/// mark such entities static.
///
/// # Errors
/// - `lightmap.setting`: a setting is out of range, or `request.camera` is not a `Camera3D`.
/// - `lightmap.camera.missing`, `lightmap.camera.conflict`: the scene has no `Camera3D`, or its
///   cameras name different assets.
/// - `lightmap.atmosphere.unsupported`: a camera, active or not, has an atmosphere out of range.
///   The project loader refuses such a scene first.
/// - `lightmap.sky.probes`: the sky stays in real time, but the target has local probes.
/// - `lightmap.static.invalid`: an entity marked static is movable as above, can change shape, has a
///   streamed texture, or has no usable world transform.
/// - `lightmap.static.missing`: no marked mesh receives light.
/// - `lightmap.uv2.missing`: the mesh of a receiver, or a level of its `MeshLods`, has no second
///   UV set.
/// - `lightmap.limit`: the scene has over 4096 receivers, 1024 lights, 4 million triangles or
///   1 GiB of decoded textures.
/// - The codes of the project loader, also when an `indirect` descriptor breaks one of its
///   limits.
pub fn collect(manifest: &Path, request: &CollectRequest) -> Result<CollectedScene> {
    request.settings.validate()?;
    let source = Source::read(manifest, request.scene.as_deref())?;
    let (project, scene) = (&source.project, &source.scene);
    let cameras = SceneCameras::read(scene, request.camera.as_deref())?;
    let sets = IndirectSets::read(project)?;
    let target = source.target(&cameras, &sets)?;
    let set = target.set();
    let texel_budget = sets.texel_budget(set.map(|(asset, _)| asset))?;

    let mut warnings = cameras.warnings();
    let sky = match request.settings.sky {
        SkyMode::Baked => baked_sky(&project.root, set, cameras.ambient(), &mut warnings)?,
        SkyMode::Realtime => {
            // Bindings then add to the diffuse light of the probes, which holds bounces already.
            if let Some((asset, _)) = set.filter(|(_, set)| set.has_probes()) {
                return Err(LightmapToolError::SkyRealtimeWithProbes {
                    asset: asset.to_owned(),
                });
            }
            Sky::None
        }
    };

    let entities = Entities::new(scene);
    let statics = Statics::find(scene, &entities)?;
    material::check_texture_sizes(project, &statics.meshes)?;
    let suns = if cameras.with_atmosphere().next().is_some() {
        authored_suns(scene)
    } else {
        Vec::new()
    };
    let others = cameras
        .with_atmosphere()
        .chain(suns.iter().map(|(entity, _)| *entity));
    let worlds = world_matrices(project, scene, &statics, others)?;
    warnings.extend(far_from_origin(&statics, &worlds));
    let exposure = cameras.exposure();
    let mut lights = bake_lights(&statics.lights, &worlds, exposure, &mut warnings)?;
    let airs = cameras.airs(&worlds)?;
    let suns = lit_suns(suns, &worlds, exposure)?;
    let air = SceneAir::new(airs, cameras.primary, suns, &sky, &lights);
    warnings.extend(
        air.differing()
            .map(|camera| ToolWarning::CameraAtmosphereDiffers {
                camera: camera.to_owned(),
            }),
    );
    air.attenuate(&mut lights);
    let mut content = Content::new(project);
    let instances = bake_instances(&statics.meshes, &worlds, &mut content, &mut warnings)?;

    let input_hash = digest::Hashed {
        settings: &request.settings,
        exposure,
        sky: &sky,
        air: &air,
        entities: &entities,
        meshes: &statics.meshes,
        instances: &instances,
        content: &content,
        lights: &statics.lights,
    }
    .input_hash();
    let Content {
        meshes, textures, ..
    } = content;
    Ok(CollectedScene {
        input: BakeInput {
            meshes,
            textures,
            instances,
            lights,
            sky: air.light_sky(sky),
        },
        settings: request.settings.clone(),
        input_hash,
        target: target.into_bake_target(),
        cameras_to_set: cameras.without_asset(),
        exposure,
        texel_budget,
        warnings,
        scene: source.scene_file,
        manifest: source.manifest_file,
    })
}

/// The project and the scene, with the hashes that their files had before they were read.
struct Source {
    project: Project,
    scene: Scene,
    scene_file: SourceFile,
    manifest_file: SourceFile,
}

impl Source {
    fn read(manifest: &Path, scene: Option<&Path>) -> Result<Self> {
        let manifest = std::fs::canonicalize(manifest).map_err(Error::from)?;
        let (manifest_file, _) = limits::read_source(manifest, limits::MAX_DOCUMENT_BYTES)?;
        // Defers asset validation, which needs every payload.
        let project = Project::load_for_graph_authoring(&manifest_file.path)?;
        let relative = scene.unwrap_or(&project.startup_scene);
        let path = confined_file(&project.root, relative)?;
        let (scene_file, _) = limits::read_source(path, limits::MAX_DOCUMENT_BYTES)?;
        let scene = load_scene(&project.root, relative)?;
        Ok(Self {
            project,
            scene,
            scene_file,
            manifest_file,
        })
    }

    fn target<'a>(
        &'a self,
        cameras: &SceneCameras<'a>,
        sets: &'a IndirectSets,
    ) -> Result<Target<'a>> {
        if let Some(asset) = cameras.named_asset()? {
            self.project.require_asset(asset, "indirect")?;
        }
        let key = scene_key(
            &self.scene.id,
            self.scene_file
                .path
                .strip_prefix(&self.project.root)
                .unwrap_or(&self.scene_file.path),
        );
        let own = format!("lightmaps-{key}");
        let asset = cameras.named_asset()?.unwrap_or(&own);
        Ok(match (self.project.assets.get(asset), sets.get(asset)) {
            (Some(asset), Some(set)) => Target::Existing(&asset.id, set),
            _ => Target::New {
                path: ["assets", "lightmaps", &key, "indirect.json"]
                    .iter()
                    .collect(),
                asset: own,
            },
        })
    }
}

/// The name of a scene in asset IDs and directories: the first 48 characters of its ID, reduced
/// to those that every file system accepts, and 8 hex digits of the BLAKE3 hash of its path. `path` is relative to
/// the project; its components are hashed with `/` between them, so the platform does not matter.
/// The publish finds the files of the scene under the same name.
pub(super) fn scene_key(id: &str, path: &Path) -> String {
    let name: String = id
        .chars()
        .take(48)
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '-' | '_') => c,
            _ => '-',
        })
        .collect();
    let parts: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    let hash = blake3::hash(parts.join("/").as_bytes()).to_hex();
    format!("{name}-{}", &hash.as_str()[..8])
}

/// The asset that receives the maps.
enum Target<'a> {
    Existing(&'a str, &'a IndirectSet),
    New { asset: String, path: PathBuf },
}

impl<'a> Target<'a> {
    fn set(&self) -> Option<(&'a str, &'a IndirectSet)> {
        match self {
            Self::Existing(asset, set) => Some((*asset, *set)),
            Self::New { .. } => None,
        }
    }
    fn into_bake_target(self) -> BakeTarget {
        match self {
            Self::Existing(asset, set) => BakeTarget::Existing {
                asset: asset.to_owned(),
                descriptor: set.file.clone(),
            },
            Self::New { asset, path } => BakeTarget::New { asset, path },
        }
    }
}

/// The entities of the scene by ID.
struct Entities<'a>(HashMap<&'a str, &'a SceneEntity>);

impl<'a> Entities<'a> {
    fn new(scene: &'a Scene) -> Self {
        Self(scene.entities.iter().map(|e| (e.id.as_str(), e)).collect())
    }
    /// The entity `id`, its parent, and so on to the root. The scene loader refuses cycles and
    /// chains over 256 levels.
    fn lineage(&self, id: &str) -> impl Iterator<Item = &'a SceneEntity> {
        std::iter::successors(self.0.get(id).copied(), |entity| {
            self.0.get(entity.parent.as_deref()?).copied()
        })
        .take(257)
    }
}

/// One mesh marked static.
struct StaticMesh<'a> {
    entity: &'a SceneEntity,
    renderer: &'a MeshRenderer,
    mark: &'a LightmapStatic,
    material: &'a MeshMaterial,
}

impl<'a> StaticMesh<'a> {
    fn of(entity: &'a SceneEntity, mark: &'a LightmapStatic) -> Option<Self> {
        let components = &entity.components;
        Some(Self {
            entity,
            renderer: components.mesh_renderer.as_ref()?,
            mark,
            material: components.material.as_ref().unwrap_or(&DEFAULT_MATERIAL),
        })
    }
    /// The texture of the material wins over that of the renderer, as in the scene extraction
    /// (`engine-project/src/runtime/retained.rs:454`).
    fn base_color(&self) -> Option<&'a str> {
        let texture = self.material.texture.as_ref();
        texture
            .or(self.renderer.texture.as_ref())
            .map(String::as_str)
    }
    fn metallic_roughness(&self) -> Option<&'a str> {
        self.material.metallic_roughness_texture.as_deref()
    }
    /// Only the built-in lit shader samples lightmaps.
    fn receives(&self) -> bool {
        self.mark.receive && self.material.shader.is_none()
    }
}

/// One enabled light of an entity marked static.
struct StaticLight<'a> {
    entity: &'a str,
    light: SceneLight,
    direct: bool,
}

/// Everything marked static that takes part in the bake, sorted by entity ID.
struct Statics<'a> {
    meshes: Vec<StaticMesh<'a>>,
    lights: Vec<StaticLight<'a>>,
}

impl<'a> Statics<'a> {
    fn find(scene: &'a Scene, entities: &Entities<'_>) -> Result<Self> {
        let mut sorted: Vec<&SceneEntity> = scene.entities.iter().collect();
        sorted.sort_by(|a, b| a.id.cmp(&b.id));
        let driven = driven(scene);
        let mut statics = Self {
            meshes: Vec::new(),
            lights: Vec::new(),
        };
        for entity in sorted {
            let Some(mark) = &entity.components.lightmap_static else {
                continue;
            };
            // Transparent meshes take no part, as in the ray-traced scene
            // (`engine-desktop/src/renderer/rt/sync.rs:66-68`).
            let mesh = StaticMesh::of(entity, mark).filter(|mesh| !mesh.material.transparent);
            let lights = light::enabled_lights(&entity.components);
            if mesh.is_none() && lights.is_empty() {
                continue;
            }
            if let Some(reason) = mesh.as_ref().and_then(changing_shape) {
                return Err(not_static(entity, reason));
            }
            if let Some(reason) = moving(entities, &driven, entity) {
                return Err(not_static(entity, reason));
            }
            statics.meshes.extend(mesh);
            statics
                .lights
                .extend(lights.into_iter().map(|light| StaticLight {
                    entity: &entity.id,
                    light,
                    direct: mark.bake == engine_project::rendering3d::LightBake::All,
                }));
        }
        let receivers = statics.meshes.iter().filter(|mesh| mesh.receives()).count();
        limits::check_receivers(receivers)?;
        limits::check_lights(statics.lights.len())?;
        if receivers == 0 {
            return Err(LightmapToolError::NothingToBake);
        }
        Ok(statics)
    }
}

fn not_static(entity: &SceneEntity, reason: String) -> LightmapToolError {
    LightmapToolError::NotStatic {
        entity: entity.id.clone(),
        reason,
    }
}

/// Why the mesh can change its shape or surface at runtime, or is not drawn as a mesh at all.
fn changing_shape(mesh: &StaticMesh<'_>) -> Option<String> {
    let components = &mesh.entity.components;
    if components.transform.is_none() {
        return Some("it has no Transform, so it is not drawn".to_owned());
    }
    if let Some(name) = SHAPE_CHANGING
        .iter()
        .find(|name| components.custom.contains_key(**name))
    {
        return Some(format!("{name} changes or replaces its mesh"));
    }
    mesh.base_color()
        .filter(|texture| texture.starts_with(STREAM_TEXTURE_PREFIX))
        .map(|texture| format!("its texture {texture} is streamed"))
}

/// The entities that a component names and moves, with the name of that component. The component
/// can be on any entity. Malformed data is left to the loader of the component.
fn driven(scene: &Scene) -> HashMap<&str, &'static str> {
    let mut targets = HashMap::new();
    for entity in &scene.entities {
        for name in ANIMATING {
            let Some(player) = entity.components.custom.get(name) else {
                continue;
            };
            match player.data.get("bindings").and_then(|list| list.as_array()) {
                Some(list) if !list.is_empty() => {
                    targets.extend(list.iter().filter_map(|id| Some((id.as_str()?, name))));
                }
                // Without bindings a player moves its own entity.
                _ => {
                    targets.insert(entity.id.as_str(), name);
                }
            }
        }
        for (name, list, field) in PART_MOVING {
            let owner = entity.components.custom.get(name);
            let parts = owner.and_then(|owner| owner.data.get(list)?.as_array());
            for part in parts.into_iter().flatten() {
                if let Some(id) = part.get(field).and_then(|id| id.as_str()) {
                    targets.insert(id, name);
                }
            }
        }
        targets.extend(sequenced(entity).map(|id| (id, SEQUENCE)));
    }
    targets
}

/// The entities that the timeline of the entity's `engine.SequencePlayer` moves, whether it plays
/// on its own or a script starts it. A track of an unknown property counts as motion.
fn sequenced(entity: &SceneEntity) -> impl Iterator<Item = &str> {
    let data = entity.components.custom.get(SEQUENCE).map(|c| &c.data);
    let bindings = data
        .and_then(|data| data.get("bindings")?.as_array())
        .filter(|bindings| !bindings.is_empty());
    let tracks = data.and_then(|data| data.pointer("/timeline/tracks")?.as_array());
    tracks
        .into_iter()
        .flatten()
        .filter(|track| track.get("property").and_then(|name| name.as_str()) != Some("camera_fov"))
        .filter_map(move |track| match bindings {
            Some(bindings) => {
                let index = usize::try_from(track.get("binding")?.as_u64()?).ok()?;
                bindings.get(index)?.as_str()
            }
            // Without bindings a player moves its own entity.
            None => Some(entity.id.as_str()),
        })
}

/// Why the entity can move: a component of its own or of an ancestor, or one that names either.
fn moving(
    entities: &Entities<'_>,
    driven: &HashMap<&str, &'static str>,
    entity: &SceneEntity,
) -> Option<String> {
    entities.lineage(&entity.id).find_map(|carrier| {
        let name = moving_component(&carrier.components)
            .or_else(|| driven.get(carrier.id.as_str()).copied())?;
        Some(if carrier.id == entity.id {
            format!("{name} moves it")
        } else {
            format!("{name} moves its ancestor {}", carrier.id)
        })
    })
}

fn moving_component(components: &Components) -> Option<&'static str> {
    let fixed = |name: &str| {
        components.custom.get(name).is_none_or(|body| {
            // A body without `motion` is dynamic.
            body.data.get("motion").and_then(|motion| motion.as_str()) == Some("fixed")
        })
    };
    let remote = components.custom.get(REPLICA).is_some_and(|replica| {
        let authority = replica.data.get("authority");
        authority.and_then(|authority| authority.as_str()) != Some("server")
    });
    let body = BODIES.into_iter().find(|name| !fixed(name));
    body.or(remote.then_some(REPLICA)).or_else(|| {
        MOVING
            .into_iter()
            .find(|name| components.custom.contains_key(*name))
    })
}

/// The world matrices of the static entities and of `others`, resolved by a headless runtime. It
/// gets a copy of the scene without lightmap bindings and `indirect` assets, whose payloads may be missing.
///
/// The runtime is never started, because that runs scripts and fails on the native components of
/// the game. So it holds the built-in components only, and what a component in
/// `Components::custom` does to a placement has to be applied to the copy here or be refused by
/// [`moving`] or [`changing_shape`].
fn world_matrices<'a>(
    project: &Project,
    scene: &Scene,
    statics: &Statics<'a>,
    others: impl Iterator<Item = &'a str>,
) -> Result<BTreeMap<&'a str, Matrix>> {
    let mut project = project.clone();
    project.assets.retain(|_, asset| asset.kind != "indirect");
    project.scene = scene.clone();
    for entity in &mut project.scene.entities {
        // As the engine does when it inserts the component, with the origin of a new world.
        if let Some(absolute) = digest::absolute_position(entity)
            && let Some(transform) = &mut entity.components.transform
        {
            transform.position = WorldOrigin::default().local(absolute);
        }
        entity.components.mesh_lightmap = None;
        if let Some(camera) = &mut entity.components.camera3d {
            camera.lighting.indirect = None;
        }
    }
    let runtime = Runtime::new_with_simulation(project, None)?;
    let world = runtime.app().world();
    let mut matrices = BTreeMap::new();
    let meshes = statics.meshes.iter().map(|mesh| mesh.entity.id.as_str());
    let lights = statics.lights.iter().map(|light| light.entity);
    for id in meshes.chain(lights).chain(others) {
        let entity = runtime
            .entity(id)
            .ok_or(LightmapError::Internal("a scene entity was not spawned"))?;
        // Only a directional light does without a transform; the renderer gives it the identity
        // (`extract_lights` in `engine-project/src/runtime/render3d.rs`).
        let matrix = if world.get::<engine_project::Transform>(entity).is_some() {
            world_transform(world, entity)?.matrix
        } else {
            std::array::from_fn(|column| {
                std::array::from_fn(|row| if row == column { 1.0 } else { 0.0 })
            })
        };
        matrices.insert(id, matrix);
    }
    Ok(matrices)
}

fn matrix_of(worlds: &BTreeMap<&str, Matrix>, entity: &str) -> Result<Matrix> {
    worlds
        .get(entity)
        .copied()
        .ok_or_else(|| LightmapError::Internal("no world matrix").into())
}

/// The warning about static entities so far from the origin that rounding moves them visibly.
fn far_from_origin(statics: &Statics<'_>, worlds: &BTreeMap<&str, Matrix>) -> Option<ToolWarning> {
    let meshes = statics.meshes.iter().map(|mesh| mesh.entity.id.as_str());
    let lights = statics.lights.iter();
    let placed = lights
        .filter(|light| !matches!(light.light, SceneLight::Directional(_)))
        .map(|light| light.entity);
    let far = |entity: &&str| {
        let position = worlds.get(*entity).map(|matrix| matrix[3]);
        position.is_some_and(|[x, y, z, _]| {
            [x, y, z]
                .iter()
                .any(|value| value.abs() > MAX_PRECISE_POSITION)
        })
    };
    // An entity can carry a mesh and several lights.
    let entities: BTreeSet<&str> = meshes.chain(placed).filter(far).collect();
    (!entities.is_empty()).then(|| ToolWarning::FarFromOrigin {
        entities: entities.into_iter().map(str::to_owned).collect(),
    })
}

fn bake_lights(
    lights: &[StaticLight<'_>],
    worlds: &BTreeMap<&str, Matrix>,
    exposure: f32,
    warnings: &mut Vec<ToolWarning>,
) -> Result<Vec<BakeLight>> {
    let mut unshadowed: Vec<String> = lights
        .iter()
        .filter(|light| !light::casts_shadows(&light.light))
        .map(|light| light.entity.to_owned())
        .collect();
    // An entity can carry several lights, which are neighbours in the list.
    unshadowed.dedup();
    if !unshadowed.is_empty() {
        warnings.push(ToolWarning::LightsWithoutShadows { lights: unshadowed });
    }
    lights
        .iter()
        .map(|light| {
            let world = matrix_of(worlds, light.entity)?;
            let mut source = light::bake_light(light.entity, &light.light, &world, exposure)?;
            source.direct = light.direct;
            Ok(source)
        })
        .collect()
}

/// The suns with their directions and their light above the air.
fn lit_suns<'a>(
    suns: Vec<(&'a str, &'a DirectionalLight)>,
    worlds: &BTreeMap<&str, Matrix>,
    exposure: f32,
) -> Result<Vec<Sun<'a>>> {
    suns.into_iter()
        .map(|(entity, authored)| {
            let world = matrix_of(worlds, entity)?;
            let light = SceneLight::Directional(authored.clone());
            let light = light::bake_light(entity, &light, &world, exposure)?;
            Sun::new(entity, authored, &light)
                .ok_or_else(|| LightmapError::Internal("a sun is no directional light").into())
        })
        .collect()
}

fn bake_instances<'a>(
    meshes: &[StaticMesh<'a>],
    worlds: &BTreeMap<&str, Matrix>,
    content: &mut Content<'a>,
    warnings: &mut Vec<ToolWarning>,
) -> Result<Vec<BakeInstance>> {
    let mut instances = Vec::with_capacity(meshes.len());
    let mut triangles = 0u64;
    let mut without_uv2 = Vec::new();
    for mesh in meshes {
        let entity = &mesh.entity.id;
        let index = content.mesh(&mesh.renderer.mesh)?;
        let loaded = &content.meshes[index];
        triangles += (loaded.indices.len() / 3) as u64;
        limits::check_triangles(triangles)?;
        if mesh.receives()
            && (loaded.uv2.is_empty() || !check_lods(mesh, index, content, warnings)?)
        {
            without_uv2.push(entity.clone());
        }
        let world_from_local = matrix_of(worlds, entity)?;
        if !invertible(&world_from_local) {
            return Err(not_static(
                mesh.entity,
                "its world transform is singular".to_owned(),
            ));
        }
        instances.push(BakeInstance {
            entity: entity.clone(),
            mesh: index,
            world_from_local,
            material: content.material(mesh)?,
            receiver: mesh.receives().then(|| BakeReceiver {
                density: mesh.mark.density,
                side: match mesh.mark.side {
                    LightmapSide::Front => BakeSide::Front,
                    LightmapSide::Back => BakeSide::Back,
                },
                seed: digest::seed(entity),
            }),
        });
    }
    if !without_uv2.is_empty() {
        return Err(LightmapError::MissingUv2 {
            entities: without_uv2,
        }
        .into());
    }
    Ok(instances)
}

/// Whether every coarser level of the receiver has a second UV set. Warns about the levels that
/// use it differently from level 0.
fn check_lods<'a>(
    mesh: &StaticMesh<'a>,
    base: usize,
    content: &mut Content<'a>,
    warnings: &mut Vec<ToolWarning>,
) -> Result<bool> {
    let Some(lods) = &mesh.entity.components.mesh_lods else {
        return Ok(true);
    };
    for (index, level) in lods.meshes.iter().enumerate() {
        match content.lod_fit(base, level)? {
            LodFit::Matches => {}
            LodFit::Differs => warnings.push(ToolWarning::LodMismatch {
                entity: mesh.entity.id.clone(),
                level: index + 1,
            }),
            LodFit::MissingUv2 => return Ok(false),
        }
    }
    Ok(true)
}

/// The renderer's own condition for a model matrix (`validate_meshes` in
/// `engine-desktop/src/renderer/scene3d.rs`).
fn invertible(matrix: &Matrix) -> bool {
    let [x, y, z] = [0, 1, 2].map(|column| [0, 1, 2].map(|row| f64::from(matrix[column][row])));
    let determinant = x[0] * (y[1] * z[2] - y[2] * z[1]) - y[0] * (x[1] * z[2] - x[2] * z[1])
        + z[0] * (x[1] * y[2] - x[2] * y[1]);
    matrix.as_flattened().iter().all(|value| value.is_finite()) && determinant.abs() > 1e-8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_key_is_safe_in_a_path_and_unique_per_file() {
        let path = Path::new("scenes").join("main.json");
        let hash = blake3::hash(b"scenes/main.json").to_hex();
        assert_eq!(
            scene_key("Main Hall/é", &path),
            format!("main-hall---{}", &hash.as_str()[..8])
        );
        assert_ne!(
            scene_key("a", &path),
            scene_key("a", Path::new("main.json"))
        );
        assert_eq!(scene_key(&"x".repeat(256), &path).len(), 57);
        assert!(!scene_key("..", &path).contains('.'));
    }

    #[test]
    fn an_animation_moves_its_bindings_or_else_its_own_entity() {
        let player = |id: &str, name: &str, data: serde_json::Value| {
            serde_json::json!({"id": id, "name": id, "components": {
                "custom": {name: {"version": 1, "data": data}}}})
        };
        let scene: Scene = serde_json::from_value(serde_json::json!({
            "schema": 1, "scene_id": "s", "entities": [
                player("a", ANIMATING[0], serde_json::json!({"bindings": ["door", 7]})),
                player("b", ANIMATING[1], serde_json::json!({"bindings": ["gate"]})),
                player("c", ANIMATING[0], serde_json::json!({"bindings": []})),
                player("d", ANIMATING[1], serde_json::json!([1])),
                player("e", "engine.SkinBinding", serde_json::json!({"bindings": ["bone"]})),
            ]
        }))
        .unwrap();
        let expected = HashMap::from([
            ("door", ANIMATING[0]),
            ("gate", ANIMATING[1]),
            ("c", ANIMATING[0]),
            ("d", ANIMATING[1]),
        ]);
        assert_eq!(driven(&scene), expected);
    }

    #[test]
    fn a_ragdoll_moves_its_bones_and_a_vehicle_its_wheel_visuals() {
        let scene: Scene = serde_json::from_value(serde_json::json!({
            "schema": 1, "scene_id": "s", "entities": [
                {"id": "a", "name": "a", "components": {"custom": {
                    "engine.Ragdoll": {"version": 1, "data": {
                        "bones": [{"bone": "hip"}, {"bone": 7}, {}, "odd", {"bone": "knee"}]}},
                    "engine.Vehicle3D": {"version": 1, "data": {
                        "wheels": [{"entity": "tyre"}, {"brake": true}]}}}}},
                {"id": "b", "name": "b", "components": {"custom": {
                    "engine.Ragdoll": {"version": 1, "data": {"bones": "odd"}},
                    "engine.Vehicle3D": {"version": 1, "data": [1]}}}},
            ]
        }))
        .unwrap();
        let expected = HashMap::from([
            ("hip", "engine.Ragdoll"),
            ("knee", "engine.Ragdoll"),
            ("tyre", "engine.Vehicle3D"),
        ]);
        assert_eq!(driven(&scene), expected);
    }

    #[test]
    fn a_sequence_moves_the_targets_of_its_pose_tracks() {
        let player = |id: &str, bindings: serde_json::Value, tracks: serde_json::Value| {
            serde_json::json!({"id": id, "name": id, "components": {"custom": {
                SEQUENCE: {"version": 1, "data": {
                    "bindings": bindings, "timeline": {"tracks": tracks}}}}}})
        };
        let track = |property: &str, binding: u64| serde_json::json!({"property": property, "binding": binding});
        let scene: Scene = serde_json::from_value(serde_json::json!({
            "schema": 1, "scene_id": "s", "entities": [
                player("a", serde_json::json!(["cam", "door", "still", "gate", "lift", 7]),
                    serde_json::json!([track("camera_fov", 0), track("translation", 1),
                        track("rotation", 3), track("scale", 4), track("scale", 5),
                        track("scale", 6), track("scale", u64::MAX), "odd", {"binding": -1}])),
                player("b", serde_json::json!([]), serde_json::json!([track("rotation", 0)])),
                player("c", serde_json::json!([]), serde_json::json!([track("camera_fov", 0)])),
                player("d", serde_json::json!(["still"]), serde_json::json!("odd")),
            ]
        }))
        .unwrap();
        let expected = ["b", "door", "gate", "lift"].map(|id| (id, SEQUENCE));
        assert_eq!(driven(&scene), HashMap::from(expected));
    }

    #[test]
    fn a_flat_or_infinite_matrix_is_not_invertible() {
        let scale = |x: f32, y: f32, z: f32| -> Matrix {
            [
                [x, 0.0, 0.0, 0.0],
                [0.0, y, 0.0, 0.0],
                [0.0, 0.0, z, 0.0],
                [5.0, 6.0, 7.0, 1.0],
            ]
        };
        assert!(invertible(&scale(1.0, -2.0, 0.5)));
        assert!(!invertible(&scale(1e-4, 1e-4, 1e-4)));
        assert!(!invertible(&scale(1.0, f32::INFINITY, 1.0)));
    }
}
