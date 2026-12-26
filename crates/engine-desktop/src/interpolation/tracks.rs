//! Opt-in translation tracks for the desktop presenter.
use super::{FrameHistory, is_jump, teleport_distance};
use bevy_ecs::prelude::{Component, Entity, Resource, With, World};
use engine_project::{
    Transform, rendering3d::SceneRenderFrame, runtime::AuthoredId, world::coordinates::render_origin,
    world_transform,
};
use engine_render_pipeline::{PresentationInterpolation, TickPositions};
use std::collections::HashMap;
use std::sync::Arc;

/// Add to a simulation entity with a Transform to interpolate its mesh and
/// expose its positions to pipeline features. Increment on short teleports.
#[derive(Component, Default)]
pub struct InterpolatePosition {
    /// Discontinuity counter. Change this in the same tick as the teleport.
    pub revision: u64,
}

/// Insert into the simulation world to snap presentation while gameplay is paused.
/// Remove on resume. Neither boundary blends across the pause.
#[derive(Resource)]
pub struct InterpolationPaused;

#[derive(Default, Debug)]
pub(super) struct Tracks {
    positions: Arc<HashMap<String, TickPositions>>,
    origin: [f64; 3],
    paused: bool,
}

impl FrameHistory {
    pub(crate) fn record(
        &mut self,
        frame: engine_project::runtime::RenderFrame,
        revision: u64,
        world: &World,
    ) -> anyhow::Result<()> {
        let paused = world.contains_resource::<InterpolationPaused>();
        let origin = render_origin(world);
        let continuous = self.scene_revision == revision
            && self.tracks.origin == origin
            && !self.tracks.paused
            && !paused;
        let limit = teleport_distance(&frame.camera);
        let mut positions = HashMap::new();
        type Track = &'static InterpolatePosition;
        type Row = (Entity, Track, Option<&'static AuthoredId>);
        if let Some(mut query) = world.try_query_filtered::<Row, With<Transform>>() {
            for (entity, track, authored) in query.iter(world) {
                let id = authored
                    .map(|value| value.id.clone())
                    .unwrap_or_else(|| format!("entity:{}", entity.to_bits()));
                let current = world_transform(world, entity)?.position();
                let previous = self
                    .tracks
                    .positions
                    .get(&id)
                    .filter(|old| {
                        continuous && old.entity == entity && old.revision == track.revision
                    })
                    .map(|old| old.current)
                    .filter(|old| !is_jump(*old, current, limit));
                positions.insert(
                    id,
                    TickPositions {
                        entity,
                        revision: track.revision,
                        previous,
                        current,
                    },
                );
            }
        }
        self.push(frame, revision);
        if !continuous {
            self.previous = None;
        }
        self.tracks.origin = origin;
        self.tracks.paused = paused;
        if !positions.is_empty() || !self.tracks.positions.is_empty() {
            self.tracks.positions = Arc::new(positions);
        }
        Ok(())
    }

    pub(crate) fn reset_motion(&mut self) {
        self.previous = None;
        for sample in Arc::make_mut(&mut self.tracks.positions).values_mut() {
            sample.previous = None;
        }
    }

    pub(crate) fn present(&self, scene: &mut SceneRenderFrame, alpha: f64, world: &mut World) {
        if self.tracks.positions.is_empty() {
            world.remove_resource::<PresentationInterpolation>();
            return;
        }
        let motion = PresentationInterpolation {
            fraction: if self.can_blend() && alpha.is_finite() {
                alpha.clamp(0.0, 1.0) as f32
            } else {
                1.0
            },
            positions: Arc::clone(&self.tracks.positions),
        };
        for mesh in &mut scene.meshes {
            if let Some(position) = motion.position(&mesh.id) {
                mesh.model[3][..3].copy_from_slice(&position);
            }
        }
        for draw in &mut scene.sprites.draws {
            if let Some(id) = draw.id.strip_prefix("mesh:")
                && let Some(position) = motion.position(id)
                && let Some(source) = draw.motion
            {
                draw.offset = std::array::from_fn(|axis| position[axis] - source.position[axis]);
            }
        }
        world.insert_resource(motion);
    }
}
