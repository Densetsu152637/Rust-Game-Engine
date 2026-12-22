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
mod cull;
mod events;
mod host;
mod locale;
mod render;
mod render3d;
mod retained;
mod scene;
mod scheduled;
mod scripts;

pub use crate::audio::RuntimeAudio;
pub use crate::services::{
    find_entity, gameplay_input, move_entity, refresh_gameplay_input, request_scene, resolve_asset,
    safe_position,
};
pub use cull::ExtractionStats;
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
}
impl Runtime {
    /// Prepare authored entities. Register native systems/scripts before start or first tick.
    pub fn new(project: Project) -> Result<Self> {
        Self::new_with_simulation(
            project,
            Some(crate::simulation::SimulationConfig::default()),
        )
    }
    /// Built-in schemas stay available when services are disabled; active writers then fail validation.
    pub fn new_with_simulation(
        project: Project,
        simulation: Option<crate::simulation::SimulationConfig>,
    ) -> Result<Self> {
        project.validate_scene(&project.scene)?;
        let mut content = Content::load(&project)?;
        let scene = project.scene.clone();
        let mut app = EngineApp::new();
        app.world_mut()
            .insert_resource(ProjectResource(Arc::new(project.clone())));
        crate::simulation::register_components(&mut app)?;
        crate::sequencer::register(&mut app)?;
        crate::ui_tree::register(&mut app)?;
        if let Some(text) = &content.text {
            text.attach_gpu(app.world().resource::<crate::ui_tree::UiGpuQueue>().clone());
        }
        crate::accessibility::register(&mut app)?;
        crate::captions::register(&mut app)?;
        crate::video::register(&mut app)?;
        app.world_mut()
            .resource_mut::<crate::captions::Captions>()
            .style
            .rich_text = content.text.is_some();
        crate::world_text::register(&mut app)?;
        crate::networking::register(&mut app)?;
        crate::acoustics::register(&mut app)?;
        crate::scripting::register(&mut app)?;
        crate::xr::register(&mut app)?;
        crate::ai::register(&mut app)?;
        crate::world::register_components(&mut app)?;
        crate::lighting2d::register(&mut app)?;
        retained::register_components(app.world_mut());
        crate::simulation::install(app.world_mut(), simulation)?;
        crate::world::install(app.world_mut())?;
        app.world_mut().insert_resource(RuntimeLog::default());
        app.world_mut().insert_resource(EntityLookup::default());
        app.world_mut().insert_resource(ActionFrame::default());
        app.world_mut().insert_resource(InputSettings {
            bindings: project.input_bindings.clone(),
            deadzone: 0.2,
            revision: 0,
        });
        let mut ui = UiModel::default();
        for (id, font) in &content.fonts {
            let font = font.clone();
            ui.set_font_metrics(id.clone(), Arc::new(move |c| font.glyph(c).advance));
        }
        app.world_mut().insert_resource(ui);
        let localization = content.localization.take().unwrap_or_default();
        let localized_locale = localization.locale();
        app.world_mut()
            .resource_mut::<crate::ui_tree::UiBindingState>()
            .set_resolver(localization.resolver());
        app.world_mut().insert_resource(localization);
        app.world_mut()
            .insert_resource(gameplay2d::World::default());
        app.world_mut().insert_resource(TriggerEvents::default());
        app.world_mut().insert_resource(GameState::default());
        app.world_mut().insert_resource(ControlLocks::default());
        app.world_mut().insert_resource(PendingScene::default());
        app.world_mut()
            .insert_resource(SceneChangeGuard(scene::refuse_while_attached));
        app.world_mut().insert_resource(ScriptRegistry::default());
        app.world_mut()
            .insert_resource(crate::rendering3d::UpscalerControl::default());
        app.world_mut()
            .insert_resource(crate::rendering3d::FrameGenerationControl::default());
        app.world_mut()
            .insert_resource(crate::rendering3d::RenderPipelineControl::default());
        app.world_mut()
            .insert_resource(crate::lights::LightingControl::default());
        app.world_mut()
            .insert_resource(crate::post::PostControl::default());
        app.world_mut()
            .insert_resource(crate::raytracing::RayTracingControl::default());
        if !app
            .world()
            .contains_resource::<crate::rendering3d::TextureStreams>()
        {
            app.world_mut()
                .insert_resource(crate::rendering3d::TextureStreams::default());
        }
        app.world_mut()
            .insert_resource(crate::acoustics::AcousticControl::default());
        app.world_mut()
            .insert_resource(crate::acoustics::AcousticHooks::default());
        crate::events::clear(app.world_mut());
        for entity in &scene.entities {
            spawn(app.world_mut(), entity);
        }
        let collision = collision_from_scene(&scene)?;
        app.world_mut().insert_resource(collision);
        let mut runtime = Self {
            app,
            project,
            scene,
            content,
            scripts: vec![],
            started: false,
            stopped: false,
            ticks: 0,
            last_dt: 0.0,
            elapsed: 0.0,
            scene_revision: 0,
            geometry: RefCell::new(BTreeMap::new()),
            shaders: RefCell::new(BTreeMap::new()),
            frustum_culling: Cell::new(true),
            mesh_bounds: RefCell::new(cull::MeshBounds::default()),
            stats: Cell::new(ExtractionStats::default()),
            retained: RefCell::new(retained::Retained::default()),
            scratch: Cell::new(false),
            shader_epoch: Cell::new(0),
            localized_generation: u64::MAX,
            localized_locale,
        };
        runtime.sync_localization()?;
        let id = crate::persistence::project_id(&runtime.project.name);
        if let Ok(root) = PersistenceStore::default_user_data_root(&id) {
            runtime.set_user_data_root(root)?;
        }
        Ok(runtime)
    }
    pub fn app(&self) -> &EngineApp {
        &self.app
    }
    pub fn app_mut(&mut self) -> &mut EngineApp {
        &mut self.app
    }
    pub fn project(&self) -> &Project {
        &self.project
    }
    pub fn active_scene(&self) -> &Scene {
        &self.scene
    }
    pub fn entity(&self, id: &str) -> Option<Entity> {
        self.app
            .world()
            .resource::<EntityLookup>()
            .get(id)
            .filter(|entity| self.app.world().get_entity(*entity).is_ok())
    }
    pub fn bindings(&self) -> &BindingMap {
        &self.app.world().resource::<InputSettings>().bindings
    }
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
    pub fn register_script(&mut self, id: impl Into<String>, factory: ScriptFactory) -> Result<()> {
        if self.started {
            return Err(Error::new(
                "runtime.started",
                "Register scripts before startup",
            ));
        }
        register_script(&mut self.app, id, factory)
    }
    pub fn start(&mut self) -> Result<()> {
        if self.stopped {
            return Err(Error::new(
                "runtime.stopped",
                "Stopped runtime cannot restart",
            ));
        }
        if self.started {
            return Ok(());
        }
        // Task pools are process-global and must exist before the first schedule
        // run; every host (desktop runner, packaged/headless runtime, editor play,
        // MCP) starts its runtime here.
        let store = self
            .app
            .world()
            .get_resource::<Persistence>()
            .map(|p| p.0.clone());
        crate::threading::start_up(&self.project.threading, store.as_deref());
        self.validate_script_bindings(&self.scene)?;
        crate::catalog::hydrate(
            self.app.world_mut(),
            &self.scene,
            &self.project.component_catalog,
        )?;
        self.validate_event_bindings()?;
        crate::networking::validate(self.app.world())?;
        let prepared = (|| {
            crate::sequencer::prepare(self.app.world_mut())?;
            crate::simulation::prepare(self.app.world_mut())?;
            crate::scripting::prepare(self.app.world_mut())?;
            crate::ai::prepare(self.app.world_mut())?;
            crate::transforms::refresh_world_transforms(self.app.world_mut())?;
            self.sync_collision()
        })();
        if let Err(error) = prepared {
            let _ = self.stop();
            return Err(error);
        }
        if let Err(error) = self.start_acoustics() {
            let _ = self.stop();
            return Err(error);
        }
        if let Err(error) = self.app.startup() {
            let error = Error::new("runtime.startup", error.to_string());
            let _ = self.stop();
            return Err(error);
        }
        self.started = true;
        if let Err(error) = self.attach_scripts() {
            let _ = self.stop();
            return Err(error);
        }
        Ok(())
    }
    pub fn tick(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        if !dt.is_finite() || dt <= 0.0 {
            return Err(Error::new(
                "runtime.delta.invalid",
                "Delta must be finite positive seconds",
            ));
        }
        if let Err(error) = self.start() {
            let _ = self.stop();
            return Err(error);
        }
        crate::threading::frame_tick(self.app.world_mut());
        let result = self.tick_inner(dt, input);
        if result.is_err() {
            let _ = self.stop();
        }
        result
    }
    fn tick_inner(&mut self, dt: f32, input: InputSnapshot) -> Result<()> {
        self.sync_localization()?;
        let input = crate::input::poll_devices(self.app.world_mut(), input);
        {
            let world = self.app.world_mut();
            world.resource_mut::<UiModel>().tick(input);
            let mut gameplay = world.resource::<UiModel>().gameplay_frame();
            if !world.resource::<ControlLocks>().0.is_empty() {
                gameplay = ActionFrame {
                    focused: gameplay.focused,
                    ..Default::default()
                };
            }
            world.insert_resource(gameplay);
        }
        crate::networking::validate(self.app.world())?;
        crate::networking::before_step(self.app.world_mut(), dt)?;
        self.attach_scripts()?;
        self.dispatch_events()?;
        let viewport = self.extract_camera().logical_size;
        let ui_input = self.app.world().resource::<UiModel>().gameplay_frame();
        let ui_text = self.content.ui_text();
        let ui_context = crate::ui_tree::UiTickContext {
            viewport,
            dt,
            text: &ui_text,
        };
        crate::video::tick(self.app.world_mut())?;
        crate::captions::tick(self.app.world_mut(), dt)?;
        crate::ui_tree::tick_world(self.app.world_mut(), &ui_context, &ui_input)?;
        let mut scripts = std::mem::take(&mut self.scripts);
        let mut failure = None;
        for script in &mut scripts {
            if self
                .app
                .world()
                .get::<Script>(script.owner)
                .is_some_and(|s| s.asset == script.asset)
                && let Err(error) = invoke_owned(self.app.world_mut(), script.owner, |world| {
                    script.script.on_update(world, script.owner, dt)
                })
            {
                failure = Some(error);
                break;
            }
        }
        self.scripts = scripts;
        if let Some(error) = failure {
            return Err(error);
        }
        refresh_gameplay_input(self.app.world_mut());
        let tick = self.ticks + 1;
        self.app
            .tick_with_post_update(dt, |world| {
                crate::networking::validate(world)?;
                crate::world::pre_simulation(world, dt)?;
                crate::scripting::step(world, dt)?;
                crate::ai::step(world, dt)?;
                crate::sequencer::step(world, dt)?;
                crate::simulation::step(world, dt)?;
                crate::networking::after_step(world, tick)?;
                crate::transforms::refresh_world_transforms(world)?;
                crate::world::post_transforms(world, dt)?;
                Ok(())
            })
            .map_err(|e| Error::new("runtime.update", e.to_string()))?;
        self.sync_collision()?;
        crate::audio::synchronize(self.app.world_mut())?;
        crate::audio::notify_physics_contacts(self.app.world_mut())?;
        self.tick_acoustics(dt)?;
        let triggers = self
            .app
            .world_mut()
            .resource_mut::<gameplay2d::World>()
            .advance_triggers();
        self.app.world_mut().resource_mut::<TriggerEvents>().0 = triggers;
        self.queue_trigger_events()?;
        crate::audio::notify_triggers(self.app.world_mut())?;
        let mut retained = Vec::new();
        let mut retirement_error = None;
        for script in std::mem::take(&mut self.scripts) {
            let still_attached = self
                .app
                .world()
                .get::<Script>(script.owner)
                .is_some_and(|s| s.asset == script.asset);
            if still_attached {
                retained.push(script);
            } else {
                if let Err(error) = destroy_script(self.app.world_mut(), script)
                    && retirement_error.is_none()
                {
                    retirement_error = Some(error);
                }
            }
        }
        self.scripts = retained;
        if let Some(error) = retirement_error {
            return Err(error);
        }
        let request = self.app.world_mut().resource_mut::<PendingScene>().0.take();
        if let Some(request) = request {
            self.transition(request)?;
        }
        self.ticks += 1;
        self.last_dt = dt;
        self.elapsed += dt as f64;
        Ok(())
    }
    /// Recompiles the `script_graph` or `text_script` asset `id` from disk. On
    /// success every instance of it restarts fresh at the next tick boundary; on
    /// failure the last good program keeps running and the error is returned.
    pub fn reload_script_asset(&mut self, id: &str) -> Result<()> {
        crate::scripting::reload_asset(self.app.world_mut(), id)
    }
    pub fn run_headless(&mut self, ticks: u64, dt: f32) -> Result<()> {
        let result = (|| {
            for _ in 0..ticks {
                self.tick(dt, ActionFrame::default())?;
            }
            Ok(())
        })();
        let stopped = self.stop();
        result.and(stopped)
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        let mut error = None;
        crate::sequencer::reset(self.app.world_mut());
        crate::video::shutdown(self.app.world_mut());
        crate::networking::shutdown(self.app.world_mut());
        crate::scripting::shutdown(self.app.world_mut());
        crate::ai::shutdown(self.app.world_mut());
        for script in std::mem::take(&mut self.scripts).into_iter().rev() {
            if let Err(e) = destroy_script(self.app.world_mut(), script)
                && error.is_none()
            {
                error = Some(e);
            }
        }
        self.app.world_mut().resource_mut::<UiModel>().clear();
        self.app
            .world_mut()
            .resource_mut::<crate::ui_tree::GameUi>()
            .clear();
        crate::ui_tree::reset_world(self.app.world_mut());
        self.app
            .world_mut()
            .resource_mut::<ControlLocks>()
            .0
            .clear();
        self.app.world_mut().resource_mut::<PendingScene>().0 = None;
        let remaining: Vec<_> = crate::walk::with::<OwnedBy>(self.app.world())
            .filter(|e| e.contains::<OwnedBy>())
            .map(|e| e.id())
            .collect();
        for entity in remaining {
            self.app.world_mut().despawn(entity);
        }
        crate::acoustics::shutdown(self.app.world_mut());
        // Back to the throughput profile with every parked worker released; the
        // next start resumes adapting.
        engine_cpu::suspend_adaptive();
        if let Err(e) = crate::audio::shutdown(self.app.world_mut())
            && error.is_none()
        {
            error = Some(e);
        }
        if let Err(e) = self.app.shutdown()
            && error.is_none()
        {
            error = Some(Error::new("runtime.shutdown", e.to_string()));
        }
        self.stopped = true;
        crate::events::discard_pending(self.app.world_mut());
        if let Some(error) = error {
            Err(error)
        } else {
            Ok(())
        }
    }
    pub fn running(&self) -> bool {
        self.started && !self.stopped
    }
    pub fn position(&self, id: &str) -> Option<[f32; 3]> {
        self.entity(id).and_then(|e| {
            crate::world_transform(self.app.world(), e)
                .ok()
                .map(|t| t.position())
        })
    }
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
