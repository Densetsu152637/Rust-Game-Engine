//! Building a [`Runtime`] from a [`Project`].
use super::*;

impl Runtime {
    /// Prepare authored entities. Register native systems/scripts before start or first tick.
    ///
    /// The simulation services are on with their default configuration; see
    /// [`Self::new_with_simulation`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::new_with_simulation`].
    pub fn new(project: Project) -> Result<Self> {
        Self::new_with_simulation(
            project,
            Some(crate::simulation::SimulationConfig::default()),
        )
    }
    /// [`Self::new`] with a chosen simulation configuration, or `None` to leave the simulation
    /// services off.
    ///
    /// Built-in schemas stay available when services are disabled; active writers then fail
    /// validation. User data goes under the default root of the project's name, when the platform
    /// gives one ([`Self::set_user_data_root`] replaces it).
    ///
    /// # Errors
    ///
    /// The startup scene is invalid, an asset cannot be read or decoded (at most one
    /// `font_config` asset is allowed: `asset.font_config.duplicate`), a component or service
    /// cannot be registered or installed, the scene's collision world or localization cannot be
    /// built, or the persistence store of the default user data root cannot be opened.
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
        register_features(&mut app, &content)?;
        retained::register_components(app.world_mut());
        crate::simulation::install(app.world_mut(), simulation)?;
        crate::world::install(app.world_mut())?;
        insert_input_resources(app.world_mut(), &project);
        let localized_locale = install_ui(app.world_mut(), &mut content);
        insert_state_resources(app.world_mut());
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
            render_thread: false,
            split: None,
        };
        runtime.sync_localization()?;
        let id = crate::persistence::project_id(&runtime.project.name);
        if let Ok(root) = PersistenceStore::default_user_data_root(&id) {
            runtime.set_user_data_root(root)?;
        }
        Ok(runtime)
    }
}

/// Register the components and services of every built-in feature on a new app.
fn register_features(app: &mut EngineApp, content: &Content) -> Result<()> {
    crate::simulation::register_components(app)?;
    crate::sequencer::register(app)?;
    crate::ui_tree::register(app)?;
    if let Some(text) = &content.text {
        text.attach_gpu(app.world().resource::<crate::ui_tree::UiGpuQueue>().clone());
    }
    crate::accessibility::register(app)?;
    crate::captions::register(app)?;
    crate::video::register(app)?;
    app.world_mut()
        .resource_mut::<crate::captions::Captions>()
        .style
        .rich_text = content.text.is_some();
    crate::world_text::register(app)?;
    crate::networking::register(app)?;
    crate::acoustics::register(app)?;
    crate::scripting::register(app)?;
    crate::xr::register(app)?;
    crate::ai::register(app)?;
    crate::world::register_components(app)?;
    crate::lighting2d::register(app)?;
    Ok(())
}

/// The log, the authored ID lookup and the input state.
fn insert_input_resources(world: &mut World, project: &Project) {
    world.insert_resource(RuntimeLog::default());
    world.insert_resource(EntityLookup::default());
    world.insert_resource(ActionFrame::default());
    world.insert_resource(InputSettings {
        bindings: project.input_bindings.clone(),
        deadzone: 0.2,
        revision: 0,
    });
}

/// Insert the UI model, with the metrics of the bitmap fonts, and the localization. Returns the
/// locale the localization starts in.
fn install_ui(world: &mut World, content: &mut Content) -> String {
    let mut ui = UiModel::default();
    for (id, font) in &content.fonts {
        let font = font.clone();
        ui.set_font_metrics(id.clone(), Arc::new(move |c| font.glyph(c).advance));
    }
    world.insert_resource(ui);
    let localization = content.localization.take().unwrap_or_default();
    let localized_locale = localization.locale();
    world
        .resource_mut::<crate::ui_tree::UiBindingState>()
        .set_resolver(localization.resolver());
    world.insert_resource(localization);
    localized_locale
}

/// The gameplay state and the host controls, as they are before the first tick.
fn insert_state_resources(world: &mut World) {
    world.insert_resource(gameplay2d::World::default());
    world.insert_resource(TriggerEvents::default());
    world.insert_resource(GameState::default());
    world.insert_resource(ControlLocks::default());
    world.insert_resource(PendingScene::default());
    world.insert_resource(SceneChangeGuard(scene::refuse_while_attached));
    world.insert_resource(ScriptRegistry::default());
    world.insert_resource(crate::rendering3d::UpscalerControl::default());
    world.insert_resource(crate::rendering3d::FrameGenerationControl::default());
    world.insert_resource(crate::rendering3d::RenderPipelineControl::default());
    world.insert_resource(crate::lights::LightingControl::default());
    world.insert_resource(crate::post::PostControl::default());
    world.insert_resource(crate::raytracing::RayTracingControl::default());
    if !world.contains_resource::<crate::rendering3d::TextureStreams>() {
        world.insert_resource(crate::rendering3d::TextureStreams::default());
    }
    world.insert_resource(crate::acoustics::AcousticControl::default());
    world.insert_resource(crate::acoustics::AcousticHooks::default());
}
