use super::*;
use engine_animation::{Animator, LocalPose, Playback};

pub(super) fn bindings(
    world: &World,
    owner: Entity,
    config: &AnimationPlayer,
) -> Result<Vec<Entity>> {
    if !config.speed.is_finite()
        || !(0.0..=100.).contains(&config.speed)
        || config.bindings.len() > 4096
    {
        return Err(invalid("Invalid animation playback limits"));
    }
    let targets = if config.bindings.is_empty() {
        vec![owner]
    } else {
        config
            .bindings
            .iter()
            .map(|id| {
                crate::services::find_entity(world, id)
                    .ok_or_else(|| invalid(format!("Missing animation binding {id}")))
            })
            .collect::<Result<Vec<_>>>()?
    };
    let mut unique = BTreeSet::new();
    for e in &targets {
        if !unique.insert(*e) || world.get::<Transform>(*e).is_none() {
            return Err(invalid(
                "Animation bindings must be unique entities with Transform",
            ));
        }
    }
    Ok(targets)
}
struct Player {
    config: AnimationPlayer,
    targets: Vec<Entity>,
    animator: Animator,
}
#[derive(Default)]
pub(super) struct Animations {
    players: BTreeMap<Entity, Player>,
}
impl Animations {
    #[allow(clippy::expect_used)] // Invariant: `bindings` checked each `Transform`.
    pub fn sync(&mut self, world: &World) -> Result<()> {
        self.players
            .retain(|e, _| world.get::<AnimationPlayer>(*e).is_some());
        for entity in crate::walk::with::<AnimationPlayer>(world) {
            if let Some(config) = entity.get::<AnimationPlayer>() {
                let targets = bindings(world, entity.id(), config)?;
                if self
                    .players
                    .get(&entity.id())
                    .is_none_or(|p| p.config != *config || p.targets != targets)
                {
                    let project = &world.resource::<crate::runtime::ProjectResource>().0;
                    let clip = load_clip(project, &config.clip)?;
                    if clip.joint_count() != targets.len() {
                        return Err(invalid("Clip joint count differs from animation bindings"));
                    }
                    let rest = targets
                        .iter()
                        .map(|e| {
                            let t = world.get::<Transform>(*e).expect("validated binding");
                            LocalPose {
                                translation: Vec3::from(t.position),
                                rotation: Quat::from_array(t.rotation).normalize(),
                                scale: Vec3::from(t.scale),
                            }
                        })
                        .collect();
                    let mut animator = Animator::new(rest).map_err(mapped)?;
                    animator
                        .play(
                            clip,
                            Playback {
                                looping: config.looping,
                                speed: config.speed,
                            },
                        )
                        .map_err(mapped)?;
                    self.players.insert(
                        entity.id(),
                        Player {
                            config: config.clone(),
                            targets,
                            animator,
                        },
                    );
                }
            }
        }
        Ok(())
    }
    pub fn step(&mut self, world: &mut World, dt: f32) -> Result<()> {
        for (owner, player) in &mut self.players {
            let events = player.animator.update(dt).map_err(mapped)?;
            for (e, pose) in player.targets.iter().zip(player.animator.pose()) {
                let mut transform = world
                    .get_mut::<Transform>(*e)
                    .ok_or_else(|| invalid("Animation target removed"))?;
                transform.position = pose.translation.to_array();
                transform.rotation = pose.rotation.to_array();
                transform.scale = pose.scale.to_array();
            }
            for event in events {
                emit(
                    world,
                    *owner,
                    None,
                    "animation.event",
                    serde_json::json!({"name":event.name,"time":event.time,"clip":player.config.clip}),
                )?;
            }
        }
        Ok(())
    }
}
