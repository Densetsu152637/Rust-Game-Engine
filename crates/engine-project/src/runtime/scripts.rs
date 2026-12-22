//! Native scripts: attaching, destroying and owning the entities their callbacks spawn.
use super::*;

pub(super) fn invoke_owned<T>(
    world: &mut World,
    owner: Entity,
    callback: impl FnOnce(&mut World) -> Result<T>,
) -> Result<T> {
    // Entities the callback spawns are recognised by their spawn tick, so an unrelated entity
    // is never recorded or looked up.
    let before = world.increment_change_tick();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(world)))
        .unwrap_or_else(|_| {
            Err(Error::new(
                "script.panic",
                "Native script callback panicked",
            ))
        });
    let created: Vec<Entity> = world.last_change_tick_scope(before, |world| {
        let mut spawned = world.query_filtered::<Entity, (
            bevy_ecs::query::Spawned,
            Without<OwnedBy>,
            Without<bevy_ecs::resource::IsResource>,
        )>();
        spawned.iter(world).collect()
    });
    for entity in created {
        world.entity_mut(entity).insert(OwnedBy(owner));
    }
    refresh_gameplay_input(world);
    result
}
pub(super) fn despawn_owned(world: &mut World, owner: Entity) {
    let children: Vec<_> = crate::walk::with::<OwnedBy>(world)
        .filter(|e| e.get::<OwnedBy>().is_some_and(|o| o.0 == owner))
        .map(|e| e.id())
        .collect();
    for child in children {
        despawn_owned(world, child);
        world.despawn(child);
    }
}

pub(super) struct ActiveScript {
    pub(super) owner: Entity,
    pub(super) asset: String,
    pub(super) script: Box<dyn NativeScript>,
}
pub(super) fn destroy_script(world: &mut World, mut script: ActiveScript) -> Result<()> {
    let result = invoke_owned(world, script.owner, |world| {
        script.script.on_destroy(world, script.owner)
    });
    despawn_owned(world, script.owner);
    result
}

impl Runtime {
    pub(super) fn validate_script_bindings(&self, scene: &Scene) -> Result<()> {
        let registry = self.app.world().resource::<ScriptRegistry>();
        for entity in &scene.entities {
            if let Some(script) = &entity.components.script
                && !registry.factories.contains_key(&script.asset)
            {
                return Err(Error::new(
                    "script.asset.unregistered",
                    format!(
                        "Script asset {} has no native factory; register it in gameplay::configure",
                        script.asset
                    ),
                )
                .at(&scene.source, &entity.id));
            }
        }
        Ok(())
    }
    pub(super) fn attach_scripts(&mut self) -> Result<()> {
        let mut pending: Vec<_> = crate::walk::with::<Script>(self.app.world())
            .filter_map(|e| e.get::<Script>().map(|s| (e.id(), s.asset.clone())))
            .filter(|(owner, asset)| {
                !self
                    .scripts
                    .iter()
                    .any(|s| s.owner == *owner && s.asset == *asset)
            })
            .collect();
        pending.sort_by_key(|(entity, _)| {
            self.app
                .world()
                .get::<AuthoredId>(*entity)
                .map(|id| id.id.clone())
                .unwrap_or_else(|| format!("entity:{}", entity.to_bits()))
        });
        for (owner, asset) in pending {
            let factory = self
                .app
                .world()
                .resource::<ScriptRegistry>()
                .factories
                .get(&asset)
                .copied()
                .ok_or_else(|| {
                    Error::new(
                        "script.asset.unregistered",
                        format!("Unregistered script asset {asset}"),
                    )
                })?;
            let mut script =
                match invoke_owned(self.app.world_mut(), owner, |world| factory(world, owner)) {
                    Ok(script) => script,
                    Err(error) => {
                        despawn_owned(self.app.world_mut(), owner);
                        return Err(error);
                    }
                };
            if let Err(error) = invoke_owned(self.app.world_mut(), owner, |world| {
                script.on_create(world, owner)
            }) {
                let _ = destroy_script(
                    self.app.world_mut(),
                    ActiveScript {
                        owner,
                        asset,
                        script,
                    },
                );
                return Err(error);
            }
            self.scripts.push(ActiveScript {
                owner,
                asset,
                script,
            });
        }
        Ok(())
    }
}
