//! Authored kinematic character controllers (`engine.CharacterController2D`,
//! `engine.CharacterController3D`) driven by engine-physics' character controller.
//!
//! The component sits on an entity that also carries a **kinematic** `engine.PhysicsBody2D/3D`
//! whose collider (box, ball, capsule, cylinder (3D) or convex hull) is the character shape.
//! Scripts, behaviours or MCP write `desired_velocity` (world space, m/s); the controller adds
//! gravity along `up`, collision response, slopes, autostep, ground snapping, pushing of
//! dynamic bodies and platform riding in every physics step, so movement is deterministic with
//! the fixed-step option. The simulated position is written back to `Transform` every frame
//! (blended between the previous and the latest step when `interpolation` is on). Writing the
//! `Transform` of a character yourself teleports it: the controller resets its ground state.
//!
//! A `NavigationAgent` on the same entity is rejected: navigation writes `Transform`
//! positions directly and would fight the controller. Feed path directions into
//! `desired_velocity` instead. See `docs/physics-character.md`.
use super::super::{invalid, mapped, world_pose, write_world_pose};
use super::{
    Context, Dimension, Feature, Frame, Interpolation, Resolved, Worlds, bodies::Record, emit,
    service, service_mut,
};
use crate::Result;
use bevy_ecs::prelude::*;
use engine_physics::{dim2, dim3};
use glam::{Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

pub use engine_project_core::simulation::physics::character::{
    AutostepSettings, CharacterController2D, CharacterController3D,
};

/// Largest distance (meters) the `Transform` may differ from what the feature wrote before the
/// difference counts as a teleport.
const TELEPORT_EPSILON: f32 = 5e-4;

/// What the feature last pushed into engine-physics for one entity, and the world positions
/// it needs to blend and to notice a teleport.
struct Link<D> {
    desc: D,
    jump: u64,
    /// Simulated world position before the latest step (the start of the interpolation).
    previous: Option<Vec3>,
    /// Local `Transform` position after the feature last wrote it. Compared in local space, so a
    /// parent that moves afterwards is not mistaken for a teleport of the character.
    written: Option<Vec3>,
}
pub(super) struct Characters {
    two: BTreeMap<Entity, Link<dim2::CharacterDesc>>,
    three: BTreeMap<Entity, Link<dim3::CharacterDesc>>,
}
impl Characters {
    pub(super) fn new() -> Self {
        Self {
            two: BTreeMap::new(),
            three: BTreeMap::new(),
        }
    }
}

fn shape_allowed(shape: super::Shape, three: bool) -> bool {
    use super::Shape::*;
    match shape {
        Box | Ball | Capsule | ConvexHull => true,
        Cylinder => three,
        TriMesh | HeightField | Compound => false,
    }
}
#[allow(clippy::expect_used)] // Invariant: without `two`, `three` is `Some`.
fn check_scene(world: &World) -> Result<()> {
    for entity in crate::walk::with_any!(world, CharacterController2D, CharacterController3D) {
        let two = entity.get::<CharacterController2D>();
        let three = entity.get::<CharacterController3D>();
        if two.is_none() && three.is_none() {
            continue;
        }
        if two.is_some() && three.is_some() {
            return Err(invalid("One character controller per entity"));
        }
        if entity.contains::<super::super::NavigationAgent>() {
            return Err(invalid(
                "A character controller cannot share an entity with a NavigationAgent; \
                 write the agent direction to desired_velocity instead",
            ));
        }
        let (motion, shape) = if let Some(c) = two {
            c.desc()?;
            let body = entity.get::<super::PhysicsBody2D>();
            (body.map(|b| b.motion), body.map(|b| b.shape))
        } else {
            three.expect("one controller is present").desc()?;
            let body = entity.get::<super::PhysicsBody3D>();
            (body.map(|b| b.motion), body.map(|b| b.shape))
        };
        let (Some(motion), Some(shape)) = (motion, shape) else {
            // A fractured body lost its engine.PhysicsBody on purpose: the controller is
            // inactive.
            if entity.contains::<super::Fractured>() {
                continue;
            }
            return Err(invalid(
                "A character controller requires a PhysicsBody of the same dimension",
            ));
        };
        if motion != super::Motion::Kinematic {
            return Err(invalid(
                "A character controller requires a kinematic physics body",
            ));
        }
        if !shape_allowed(shape, three.is_some()) {
            return Err(invalid(
                "Character shapes are box, ball, capsule, cylinder (3D) or convex_hull",
            ));
        }
    }
    Ok(())
}

macro_rules! dimension {
    ($sync:ident, $events:ident, $component:ident, $dim:ident, $field:ident, $number:literal, $flat:expr, $array:expr) => {
        fn $sync(
            worlds: &mut Worlds,
            bodies: &super::Bodies,
            links: &mut BTreeMap<Entity, Link<$dim::CharacterDesc>>,
            world: &World,
        ) -> Result<()> {
            let physics = &mut worlds.$field;
            let stale: Vec<Entity> = links
                .keys()
                .filter(|e| world.get::<$component>(**e).is_none())
                .copied()
                .collect();
            for entity in stale {
                physics.remove_character(entity.to_bits());
                links.remove(&entity);
            }
            for entity in crate::walk::with::<$component>(world) {
                let e = entity.id();
                let Some(config) = entity.get::<$component>() else {
                    continue;
                };
                if !bodies.$field.contains_key(&e) {
                    // No body (starved, or fractured): the controller waits, or ends with it.
                    if links.remove(&e).is_some() {
                        physics.remove_character(e.to_bits());
                    }
                    continue;
                }
                let id = e.to_bits();
                let desc = config.desc()?;
                match links.get_mut(&e) {
                    Some(link) if physics.is_character(id) => {
                        if link.desc != desc {
                            physics.set_character_desc(id, desc).map_err(mapped)?;
                            link.desc = desc;
                        }
                        // A `Transform` the feature did not write is a teleport.
                        if let Some(written) = link.written {
                            let local = entity
                                .get::<crate::Transform>()
                                .map_or(written, |t| Vec3::from(t.position));
                            if ((local - written) * $flat).length() > TELEPORT_EPSILON {
                                let at = world_pose(world, e)?.2;
                                physics
                                    .set_character_position(id, $array(at))
                                    .map_err(mapped)?;
                                link.previous = None;
                            }
                        }
                    }
                    _ => {
                        physics.insert_character(id, desc).map_err(mapped)?;
                        links.insert(
                            e,
                            Link {
                                desc,
                                jump: config.jump,
                                previous: None,
                                written: None,
                            },
                        );
                    }
                }
                physics
                    .set_character_velocity(id, config.desired_velocity)
                    .map_err(mapped)?;
                #[allow(clippy::expect_used)] // Invariant: the `match` kept or inserted it.
                let link = links.get_mut(&e).expect("link was inserted above");
                if config.jump != link.jump {
                    link.jump = config.jump;
                    if physics.character_state(id).is_some_and(|s| s.grounded) {
                        physics
                            .character_jump(id, config.jump_speed)
                            .map_err(mapped)?;
                    }
                }
            }
            Ok(())
        }
        fn $events(feature: &dyn Feature, worlds: &mut Worlds, world: &mut World) -> Result<()> {
            for event in worlds.$field.drain_character_events() {
                let Some(target) = Entity::try_from_bits(event.id) else {
                    continue;
                };
                if world.get_entity(target).is_err() {
                    continue;
                }
                let mut payload = json!({"dimension": $number});
                let mut names = Vec::new();
                match event.kind {
                    $dim::CharacterEventKind::Grounded { impact_speed } => {
                        payload["impact_speed"] = json!(impact_speed);
                        names.push("grounded");
                        let threshold = world
                            .get::<$component>(target)
                            .map_or(f32::MAX, |c| c.landing_min_speed);
                        if impact_speed >= threshold {
                            names.push("landed");
                        }
                    }
                    $dim::CharacterEventKind::LeftGround => names.push("left_ground"),
                    $dim::CharacterEventKind::WallStart { normal } => {
                        payload["phase"] = json!("start");
                        payload["normal"] = json!(normal);
                        names.push("wall");
                    }
                    $dim::CharacterEventKind::WallStop { normal } => {
                        payload["phase"] = json!("stop");
                        payload["normal"] = json!(normal);
                        names.push("wall");
                    }
                    // Event kinds added to engine-physics later have no script event yet.
                    _ => {}
                }
                for name in names {
                    emit(world, feature, name, target, None, payload.clone())?;
                }
            }
            Ok(())
        }
    };
}
dimension!(
    sync_two,
    events_two,
    CharacterController2D,
    dim2,
    two,
    2,
    Vec3::new(1., 1., 0.),
    |p: Vec3| [p.x, p.y]
);
dimension!(
    sync_three,
    events_three,
    CharacterController3D,
    dim3,
    three,
    3,
    Vec3::ONE,
    |p: Vec3| p.to_array()
);

/// Writes the simulated pose of every controlled body to its `Transform`, blended between the
/// previous and the latest step by `alpha`, and remembers what it wrote.
fn write_poses<D>(
    links: &mut BTreeMap<Entity, Link<D>>,
    pose_of: impl Fn(Entity) -> Option<(Vec3, Quat, Vec3)>,
    alpha: f32,
    world: &mut World,
) -> Result<()> {
    let mut writes: Vec<_> = links
        .iter()
        .filter_map(|(e, link)| {
            let (scale, rotation, position) = pose_of(*e)?;
            let position = link
                .previous
                .map_or(position, |previous| previous.lerp(position, alpha));
            Some((*e, scale, rotation, position))
        })
        .collect();
    // Parents before children, like dynamic write-back.
    writes.sort_by_key(|(e, ..)| super::bodies::depth(world, *e));
    for (e, scale, rotation, position) in writes {
        if world.get_entity(e).is_ok() {
            write_world_pose(world, e, scale, rotation, position)?;
            if let Some(link) = links.get_mut(&e) {
                link.written = world
                    .get::<crate::Transform>(e)
                    .map(|t| Vec3::from(t.position));
            }
        }
    }
    Ok(())
}

impl Feature for Characters {
    fn name(&self) -> &'static str {
        "character"
    }
    fn register_components(&self, app: &mut engine_core::EngineApp) -> Result<()> {
        crate::register_component::<CharacterController2D>(app, "engine.CharacterController2D", 1)?;
        crate::register_component::<CharacterController3D>(app, "engine.CharacterController3D", 1)
    }
    fn validate(&self, world: &World, _settings: &Resolved) -> Result<()> {
        check_scene(world)
    }
    fn sync(&mut self, cx: Context<'_>, world: &World) -> Result<()> {
        sync_two(cx.worlds, cx.bodies, &mut self.two, world)?;
        sync_three(cx.worlds, cx.bodies, &mut self.three, world)
    }
    fn before_substep(&mut self, cx: Context<'_>, _dt: f32) -> Result<()> {
        // The pose before the step is the start of the interpolation toward its result.
        let (worlds, bodies) = (&*cx.worlds, cx.bodies);
        for (e, link) in &mut self.two {
            link.previous = bodies
                .two
                .get(e)
                .and_then(|record| pose_two(worlds, record, *e))
                .map(|pose| pose.2);
        }
        for (e, link) in &mut self.three {
            link.previous = bodies
                .three
                .get(e)
                .and_then(|record| pose_three(worlds, record, *e))
                .map(|pose| pose.2);
        }
        Ok(())
    }
    fn after_substep(&mut self, cx: Context<'_>, world: &mut World, _dt: f32) -> Result<()> {
        events_two(self, cx.worlds, world)?;
        events_three(self, cx.worlds, world)
    }
    fn after_frame(&mut self, cx: Context<'_>, world: &mut World, frame: Frame) -> Result<()> {
        let (worlds, bodies) = (&*cx.worlds, cx.bodies);
        let alpha = if cx.settings.interpolation == Interpolation::Interpolate {
            frame.alpha
        } else {
            1.
        };
        write_poses(
            &mut self.two,
            |e| pose_two(worlds, bodies.two.get(&e)?, e),
            alpha,
            world,
        )?;
        write_poses(
            &mut self.three,
            |e| pose_three(worlds, bodies.three.get(&e)?, e),
            alpha,
            world,
        )
    }
}
fn pose_two(
    worlds: &Worlds,
    record: &Record<super::PhysicsBody2D>,
    e: Entity,
) -> Option<(Vec3, Quat, Vec3)> {
    let pose = worlds.two.pose(e.to_bits())?;
    Some((
        record.pose.0,
        Quat::from_rotation_z(pose.rotation),
        Vec3::new(pose.position[0], pose.position[1], record.pose.2.z),
    ))
}
fn pose_three(
    worlds: &Worlds,
    record: &Record<super::PhysicsBody3D>,
    e: Entity,
) -> Option<(Vec3, Quat, Vec3)> {
    let pose = worlds.three.pose(e.to_bits())?;
    Some((
        record.pose.0,
        Quat::from_array(pose.rotation),
        Vec3::from(pose.position),
    ))
}

// ---- Native API ----------------------------------------------------------------------

/// Simulated contact state of a character, from [`character_state`]. 2D characters report
/// X/Y vectors with Z 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterReadout {
    /// The world of the controller.
    pub dimension: Dimension,
    /// Standing on walkable ground.
    pub grounded: bool,
    /// Grounded on a tilted surface.
    pub on_slope: bool,
    /// Sliding down a slope too steep to stand on.
    pub sliding: bool,
    /// Normal of the ground (`up` when not grounded).
    pub ground_normal: Vec3,
    /// The entity the character stands on, if it is a physics body.
    pub ground_entity: Option<Entity>,
    /// Pushed against a wall in the last step.
    pub wall_contact: bool,
    /// Normal of the last wall touched (zero until one was touched).
    pub wall_normal: Vec3,
    /// Displacement of the last step including platform motion, and its velocity.
    pub translation: Vec3,
    /// Velocity of the last step, `translation` per second.
    pub velocity: Vec3,
    /// Part of `velocity` inherited from the platform.
    pub ground_velocity: Vec3,
    /// Speed along `up` from gravity and jumps.
    pub vertical_speed: f32,
}
fn vec3(v: [f32; 2]) -> Vec3 {
    Vec3::new(v[0], v[1], 0.)
}
/// Sets `desired_velocity` (world space, m/s) on the entity's character controller; the
/// controller applies it every physics step. 2D controllers use X and Y.
///
/// # Errors
/// Returns an error when `velocity` is not finite or the entity has no character controller.
pub fn set_character_velocity(world: &mut World, entity: Entity, velocity: Vec3) -> Result<()> {
    if !velocity.is_finite() {
        return Err(invalid("Character velocity must be finite"));
    }
    if let Some(mut c) = world.get_mut::<CharacterController3D>(entity) {
        c.desired_velocity = velocity.to_array();
        return Ok(());
    }
    let mut c = world
        .get_mut::<CharacterController2D>(entity)
        .ok_or_else(|| invalid("Entity has no character controller"))?;
    c.desired_velocity = [velocity.x, velocity.y];
    Ok(())
}
/// Requests a jump of the controller's `jump_speed`; applied if the character is grounded
/// on the next simulation sync.
///
/// # Errors
/// Returns an error when the entity has no character controller.
pub fn character_jump(world: &mut World, entity: Entity) -> Result<()> {
    if let Some(mut c) = world.get_mut::<CharacterController3D>(entity) {
        c.jump += 1;
        return Ok(());
    }
    let mut c = world
        .get_mut::<CharacterController2D>(entity)
        .ok_or_else(|| invalid("Entity has no character controller"))?;
    c.jump += 1;
    Ok(())
}
/// Sets the character's speed along `up` to `speed` (m/s) on the next physics step,
/// whether or not it is grounded (air jumps, bounce pads). The character must be synced.
///
/// # Errors
/// Returns an error when the entity has no character controller, physics services are disabled or engine-physics
/// rejects the jump (the character is not synced or `speed` is invalid).
pub fn character_impulse(world: &mut World, entity: Entity, speed: f32) -> Result<()> {
    let dimension = if world.get::<CharacterController3D>(entity).is_some() {
        Dimension::Three
    } else if world.get::<CharacterController2D>(entity).is_some() {
        Dimension::Two
    } else {
        return Err(invalid("Entity has no character controller"));
    };
    let id = entity.to_bits();
    let mut physics = service_mut(world)?;
    match dimension {
        Dimension::Two => physics.worlds.two.character_jump(id, speed),
        Dimension::Three => physics.worlds.three.character_jump(id, speed),
    }
    .map_err(mapped)
}
/// Contact and motion state of the entity's character after the last physics step.
///
/// # Errors
/// Returns an error when physics services are disabled or the entity has no synced character controller.
pub fn character_state(world: &World, entity: Entity) -> Result<CharacterReadout> {
    let physics = service(world)?;
    let id = entity.to_bits();
    let missing = || invalid("Entity has no synced character controller");
    if let Some(s) = physics.worlds.three.character_state(id) {
        return Ok(CharacterReadout {
            dimension: Dimension::Three,
            grounded: s.grounded,
            on_slope: s.on_slope,
            sliding: s.sliding,
            ground_normal: Vec3::from(s.ground_normal),
            ground_entity: s.ground_body.and_then(Entity::try_from_bits),
            wall_contact: s.wall_contact,
            wall_normal: Vec3::from(s.wall_normal),
            translation: Vec3::from(s.translation),
            velocity: Vec3::from(s.velocity),
            ground_velocity: Vec3::from(s.ground_velocity),
            vertical_speed: s.vertical_speed,
        });
    }
    let s = physics.worlds.two.character_state(id).ok_or_else(missing)?;
    Ok(CharacterReadout {
        dimension: Dimension::Two,
        grounded: s.grounded,
        on_slope: s.on_slope,
        sliding: s.sliding,
        ground_normal: vec3(s.ground_normal),
        ground_entity: s.ground_body.and_then(Entity::try_from_bits),
        wall_contact: s.wall_contact,
        wall_normal: vec3(s.wall_normal),
        translation: vec3(s.translation),
        velocity: vec3(s.velocity),
        ground_velocity: vec3(s.ground_velocity),
        vertical_speed: s.vertical_speed,
    })
}
