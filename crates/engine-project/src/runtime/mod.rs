//! The running game: a [`Runtime`] owns the app, the active scene and its scripts, advances them
//! one tick at a time and extracts what a renderer draws. The kernel types (frames, script
//! registry, resources) come from `engine-project-core` and are re-exported here.
use crate::{
    Error, Result,
    content::{self, FontAtlas, Mesh, Texture},
    gameplay2d::{self, TriggerEvent},
    input::{ActionFrame, BindingMap, InputSnapshot},
    persistence::{PersistenceOptions, PersistenceStore},
    schema::*,
    ui::UiModel,
};
use bevy_ecs::prelude::*;
use engine_core::EngineApp;
use serde::Serialize;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

mod acoustics;
mod construct;
mod cull;
mod events;
mod host;
mod lifecycle;
mod locale;
mod render;
mod render3d;
mod retained;
mod scene;
mod scheduled;
mod scripts;
mod split;
mod weather;

pub use crate::audio::RuntimeAudio;
pub use crate::services::{
    find_entity, gameplay_input, move_entity, refresh_gameplay_input, request_scene, resolve_asset,
    safe_position,
};
pub use cull::{ExtractionStats, MAX_ASPECT as MAX_CULLED_ASPECT};
pub(crate) use engine_project_core::runtime::spawn::{collision_from_scene, spawn};
pub use engine_project_core::runtime::{
    AuthoredId, BlendMode, ControlLocks, Draw, DrawMotion, DrawSpace, DrawState, EntityLookup,
    GameState, InputSettings, NativeScript, OwnedBy, PendingScene, Persistence, ProjectResource,
    RenderFrame, RuntimeHost, RuntimeLog, SceneRequest, ScriptFactory, ScriptRegistry, SpriteFrame,
    TriggerEvents, WorldOrigin, register_script, snap_to_pixels, spawn_owned,
};
use engine_project_core::runtime::{SceneChangeGuard, spawn::apply_components};
use render::Content;
pub use retained::ExtractionDelta;
pub use scene::RuntimeSnapshot;
use scripts::{ActiveScript, destroy_script, invoke_owned};

/// A running game built from a [`Project`]: the app and its world, the active scene, the
/// attached scripts and the caches of the render extraction.
///
/// The runtime keeps its state in resources of its world. A host that removes one of them
/// through [`Self::app_mut`] makes the methods that read it panic. Dropping the runtime stops
/// it and discards the error; call [`Self::stop`] to see it.
#[must_use]
pub struct Runtime {
    app: EngineApp,
    project: Project,
    scene: Scene,
    content: Content,
    scripts: Vec<ActiveScript>,
    started: bool,
    stopped: bool,
    ticks: u64,
    /// Seconds of the last completed tick (the particle clock's step).
    last_dt: f32,
    elapsed: f64,
    scene_revision: u64,
    geometry: RefCell<BTreeMap<String, (blake3::Hash, Arc<Mesh>)>>,
    /// Shader sources read from `shader` and compiled from `graph` assets, by asset ID and
    /// whether it is the lit 2D variant. See [`Runtime::cached_shader`].
    shaders: RefCell<BTreeMap<(String, bool), Arc<str>>>,
    /// Whether `extract_scene_frame` culls against the active camera ([`Runtime::set_frustum_culling`]).
    frustum_culling: Cell<bool>,
    /// Local boxes of the meshes the frames carry, by mesh identity.
    mesh_bounds: RefCell<cull::MeshBounds>,
    /// What the last scene extraction did with the mesh renderers.
    stats: Cell<ExtractionStats>,
    /// Per-entity render records kept between scene extractions (`retained.rs`).
    retained: RefCell<retained::Retained>,
    /// The next scene extraction rebuilds every record ([`Runtime::extract_scene_frame_from_scratch`]).
    scratch: Cell<bool>,
    /// Bumped when a shader source is dropped; records hold the sources they were built with.
    shader_epoch: Cell<u64>,
    /// Localization generation last applied to the text engine, and its locale.
    localized_generation: u64,
    localized_locale: String,
    /// The host renders on its own thread ([`Runtime::reserve_render_thread`]).
    render_thread: bool,
    /// The split tick between [`Runtime::tick_update`] and [`Runtime::tick_extract`].
    split: Option<split::SplitTick>,
}
impl Runtime {
    /// The app and, through it, the world.
    pub fn app(&self) -> &EngineApp {
        &self.app
    }
    /// Mutable access to the app, to register native systems and resources.
    pub fn app_mut(&mut self) -> &mut EngineApp {
        &mut self.app
    }
    /// The project the runtime was built from.
    pub fn project(&self) -> &Project {
        &self.project
    }
    /// The authored form of the active scene, as it was loaded; [`Self::snapshot`] gives the
    /// live entities.
    pub fn active_scene(&self) -> &Scene {
        &self.scene
    }
    /// The live entity with the authored ID `id`.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn entity(&self, id: &str) -> Option<Entity> {
        self.app
            .world()
            .resource::<EntityLookup>()
            .get(id)
            .filter(|entity| self.app.world().get_entity(*entity).is_ok())
    }
    /// The active input bindings.
    ///
    /// # Panics
    ///
    /// When the host removed the [`InputSettings`] resource.
    pub fn bindings(&self) -> &BindingMap {
        &self.app.world().resource::<InputSettings>().bindings
    }
    /// Play the project's audio through `control`.
    ///
    /// # Errors
    ///
    /// `runtime.started` after startup, or an audio asset whose path cannot be resolved.
    pub fn set_audio(&mut self, control: engine_audio::AudioControl) -> Result<()> {
        if self.started {
            return Err(Error::new(
                "runtime.started",
                "Configure audio before startup",
            ));
        }
        let audio = crate::audio::RuntimeAudio::new(control, &self.project)?;
        self.app.world_mut().insert_resource(audio);
        Ok(())
    }
    /// Keep saves and settings under `root`, in place of the platform's default.
    ///
    /// # Errors
    ///
    /// `runtime.started` after startup, or the persistence store cannot be opened under `root`.
    pub fn set_user_data_root(&mut self, root: PathBuf) -> Result<()> {
        if self.started {
            return Err(Error::new(
                "runtime.started",
                "Configure user data before startup",
            ));
        }
        let id = crate::persistence::project_id(&self.project.name);
        let store = PersistenceStore::new(PersistenceOptions::new(root, id))?;
        self.app
            .world_mut()
            .insert_resource(Persistence(Arc::new(store)));
        Ok(())
    }
    /// Register the native factory of the script asset `id`, replacing an earlier one.
    ///
    /// # Errors
    ///
    /// `runtime.started` after startup, or `script.asset.invalid` for an empty `id`.
    pub fn register_script(&mut self, id: impl Into<String>, factory: ScriptFactory) -> Result<()> {
        if self.started {
            return Err(Error::new(
                "runtime.started",
                "Register scripts before startup",
            ));
        }
        register_script(&mut self.app, id, factory)
    }
    /// Recompiles the `script_graph` or `text_script` asset `id` from disk. On
    /// success every instance of it restarts fresh at the next tick boundary; on
    /// failure the last good program keeps running and the error is returned.
    ///
    /// # Errors
    ///
    /// The runtime has no script service (`script.unavailable`), `id` is not an asset it can
    /// reload, or the asset does not compile.
    pub fn reload_script_asset(&mut self, id: &str) -> Result<()> {
        crate::scripting::reload_asset(self.app.world_mut(), id)
    }
    /// Whether the runtime has started and not stopped.
    pub fn running(&self) -> bool {
        self.started && !self.stopped
    }
    /// The world position of the entity with the authored ID `id`; `None` when there is no such
    /// entity or its transform cannot be resolved.
    ///
    /// # Panics
    ///
    /// When the host removed a resource the runtime keeps in its world (see [`Runtime`]).
    pub fn position(&self, id: &str) -> Option<[f32; 3]> {
        self.entity(id).and_then(|e| {
            crate::world_transform(self.app.world(), e)
                .ok()
                .map(|t| t.position())
        })
    }
    /// Move the entity `id` by `delta` on the 2D plane against the collision world.
    ///
    /// # Errors
    ///
    /// The errors of [`crate::services::move_entity`].
    pub fn move_entity(&mut self, id: &str, delta: [f32; 2]) -> Result<gameplay2d::MoveResult> {
        crate::services::move_entity(self.app.world_mut(), id, delta)
    }
    fn sync_collision(&mut self) -> Result<()> {
        crate::services::sync_collision(self.app.world_mut())
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
