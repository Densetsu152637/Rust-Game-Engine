//! [`RuntimeHost`] for [`Runtime`].
use super::{Runtime, RuntimeHost};
use crate::schema::Scene;
use bevy_ecs::prelude::World;

impl RuntimeHost for Runtime {
    fn active_scene(&self) -> &Scene {
        &self.scene
    }
    fn running(&self) -> bool {
        Self::running(self)
    }
    fn world(&self) -> &World {
        self.app.world()
    }
    fn world_mut(&mut self) -> &mut World {
        self.app.world_mut()
    }
}
