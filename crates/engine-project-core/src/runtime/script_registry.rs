//! Kernel: native script registration and ownership. Imports only core-layer modules
//! (`scripts/ci/check-project-layers.sh`).
use crate::{Error, Result, runtime::OwnedBy};
use bevy_ecs::prelude::{Bundle, Entity, Resource, World};
use engine_core::EngineApp;
use std::collections::BTreeMap;

/// Explicit ownership for native systems outside a script callback. ECS storage is Bevy's.
///
/// # Errors
/// Returns `script.owner.dead` when the owner no longer exists.
pub fn spawn_owned<B: Bundle>(world: &mut World, owner: Entity, bundle: B) -> Result<Entity> {
    if world.get_entity(owner).is_err() {
        return Err(Error::new(
            "script.owner.dead",
            "Cannot spawn for a dead owner",
        ));
    }
    Ok(world.spawn((OwnedBy(owner), bundle)).id())
}

/// Native code has full World access; callbacks run serially at lifecycle boundaries.
/// Use ordinary Bevy schedules for data-parallel custom component systems.
pub trait NativeScript: Send + Sync + 'static {
    /// Handles an engine event.
    ///
    /// # Errors
    /// The script's own failure.
    fn on_event(
        &mut self,
        _world: &mut World,
        _owner: Entity,
        _event: &crate::EngineEvent,
    ) -> Result<()> {
        Ok(())
    }
    /// Called when the script is created.
    ///
    /// # Errors
    /// The script's own failure.
    fn on_create(&mut self, _world: &mut World, _owner: Entity) -> Result<()> {
        Ok(())
    }
    /// Called every tick.
    ///
    /// # Errors
    /// The script's own failure.
    fn on_update(&mut self, _world: &mut World, _owner: Entity, _dt: f32) -> Result<()> {
        Ok(())
    }
    /// Called when the script is removed.
    ///
    /// # Errors
    /// The script's own failure.
    fn on_destroy(&mut self, _world: &mut World, _owner: Entity) -> Result<()> {
        Ok(())
    }
}
/// Creates the script of an entity.
pub type ScriptFactory = fn(&mut World, Entity) -> Result<Box<dyn NativeScript>>;
/// The registered native scripts.
#[derive(Resource, Default)]
pub struct ScriptRegistry {
    /// Factories by name.
    pub factories: BTreeMap<String, ScriptFactory>,
}
/// Called by an external game's configure(&mut EngineApp), keyed by manifest asset ID.
///
/// # Errors
/// Returns `script.asset.invalid` when the script cannot be registered under that name.
pub fn register_script(
    app: &mut EngineApp,
    asset_id: impl Into<String>,
    factory: ScriptFactory,
) -> Result<()> {
    let id = asset_id.into();
    if id.is_empty() {
        return Err(Error::new(
            "script.asset.invalid",
            "Script asset ID must not be empty",
        ));
    }
    if !app.world().contains_resource::<ScriptRegistry>() {
        app.world_mut().insert_resource(ScriptRegistry::default());
    }
    app.world_mut()
        .resource_mut::<ScriptRegistry>()
        .factories
        .insert(id, factory);
    Ok(())
}
