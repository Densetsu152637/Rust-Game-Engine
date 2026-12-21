//! Kinematic character controllers (docs/physics-character.md).
//!
//! Dimension-generic: `dim2.rs` and `dim3.rs` each include this file with
//! `#[path = "features/character.rs"] mod character;`.
//!
//! A character is an existing kinematic body (its single collider is the character shape).
//! The controller is Rapier's `KinematicCharacterController` (slopes, autostep, snap to
//! ground, sliding, collision impulses on dynamic bodies). The pieces Rapier does not
//! provide are implemented here: gravity and jump velocity, riding moving platforms, the
//! ground body/normal read-back and grounded / wall events.
//!
//! # Step contract
//!
//! Everything happens in the extension `pre_step` hook: the controller moves the body with
//! `set_next_kinematic_translation`, Rapier then carries it to the target during the step.
//! Scene queries use the broad phase built by the previous `step`, so colliders inserted
//! since then are invisible until the next step (the same freshness note as Rapier's own
//! query pipeline); step the world once after building a scene.
//!
//! # Platforms
//!
//! The ground found after a move is remembered as `(body, body-local point)`. On the next
//! step the character receives that point's displacement: exact `next_position - position`
//! for kinematic platforms (including rotation), `velocity * dt` for dynamic ones. The
//! character's own motion is computed relative to the platform. Rapier's controller adds
//! the velocity of a kinematic parent itself, but only while it resolves a hit (and its
//! velocity setters cannot zero a position-based body), so a standing character is not pushed
//! into the floor with gravity: it is held by snap-to-ground, which avoids double counting.
//! A character pressed into a moving kinematic platform by a wall or slope may still
//! receive Rapier's platform velocity as well.
use super::*;
use crate::{Error, Result};
use rapier::control::{CharacterLength, KinematicCharacterController};
use std::collections::BTreeMap;

#[path = "character/step.rs"]
mod step;
use step::step_one;

/// Most undrained character events kept; later events are dropped (and counted).
pub const MAX_CHARACTER_EVENTS: usize = 65_536;
/// Largest vertical speed (m/s) the controller integrates.
const MAX_VERTICAL_SPEED: f32 = 1000.;
/// Ground contact normals within this angle (radians) of `up` are not "on a slope".
const FLAT_ANGLE: f32 = 0.035;
/// Extra distance (meters) beyond the skin used to look for the ground body.
const GROUND_PROBE: f32 = 0.06;
/// A wall hit has a normal no more than ~105 degrees from `up`.
const CEILING_DOT: f32 = -0.26;
/// Seconds a wall contact persists after the last hit.
const WALL_HOLD: f32 = 0.05;

/// Automatic stepping over small ledges (Rapier `CharacterAutostep`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Autostep {
    /// Highest ledge in meters that is stepped over.
    pub max_height: f32,
    /// Free space in meters required beyond the ledge edge.
    pub min_width: f32,
    /// Whether dynamic bodies count as steps.
    pub include_dynamic_bodies: bool,
}
impl Default for Autostep {
    fn default() -> Self {
        Self {
            max_height: 0.3,
            min_width: 0.1,
            include_dynamic_bodies: true,
        }
    }
}

/// Controller settings. Lengths are meters, angles radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterDesc {
    /// World "up" direction (normalized on insertion). Default +Y.
    pub up: Position,
    /// Gap kept between the character and what it touches (`0.0001..=1`).
    pub offset: f32,
    /// Slide along obstacles instead of stopping at the first hit.
    pub slide: bool,
    /// Steepest slope the character walks up (`0..=pi/2`).
    pub max_slope_climb_angle: f32,
    /// Slopes steeper than this make a grounded character slide down (`0..=pi/2`).
    pub min_slope_slide_angle: f32,
    /// Climbs steps up to a height; `None` disables stepping.
    pub autostep: Option<Autostep>,
    /// Keeps the character on the ground when it is at most this far above it (`0..=10`).
    pub snap_to_ground: Option<f32>,
    /// Mass in kg used when pushing dynamic bodies it walks into; `0` disables pushing.
    /// Rapier transfers the character velocity scaled by `m_body * m / (m_body + m)`, so a
    /// heavier character pushes harder.
    pub push_mass: f32,
    /// Multiplier on the world gravity along `up` (`0..=100`); `0` gives a flying character.
    pub gravity_scale: f32,
    /// Rapier's `normal_nudge_factor` (`0..=0.1`).
    pub normal_nudge: f32,
}
impl Default for CharacterDesc {
    fn default() -> Self {
        let mut up = Position::default();
        up[1] = 1.;
        Self {
            up,
            offset: 0.01,
            slide: true,
            max_slope_climb_angle: std::f32::consts::FRAC_PI_4,
            min_slope_slide_angle: std::f32::consts::FRAC_PI_4,
            autostep: None,
            snap_to_ground: Some(0.2),
            push_mass: 0.,
            gravity_scale: 1.,
            normal_nudge: 1e-4,
        }
    }
}
impl CharacterDesc {
    /// Checks every field and returns the settings with `up` normalized.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a field is non-finite or out of range.
    pub fn validate(self) -> Result<Self> {
        let half_pi = std::f32::consts::FRAC_PI_2;
        let up = vector(self.up);
        let length = up.length();
        let ok = crate::finite(&self.up)
            && (1e-3..=1e8).contains(&length)
            && (1e-4..=1.).contains(&self.offset)
            && (0. ..=half_pi).contains(&self.max_slope_climb_angle)
            && (0. ..=half_pi).contains(&self.min_slope_slide_angle)
            && self.snap_to_ground.is_none_or(|d| (0. ..=10.).contains(&d))
            && (0. ..=1e6).contains(&self.push_mass)
            && (0. ..=100.).contains(&self.gravity_scale)
            && (0. ..=0.1).contains(&self.normal_nudge)
            && self.autostep.is_none_or(|a| {
                crate::dimension(a.max_height) && (0. ..=100.).contains(&a.min_width)
            });
        if !ok {
            return Err(Error::Invalid("invalid character controller settings"));
        }
        Ok(Self {
            up: (up / length).to_array(),
            ..self
        })
    }
    fn controller(&self) -> KinematicCharacterController {
        KinematicCharacterController {
            up: vector(self.up),
            offset: CharacterLength::Absolute(self.offset),
            slide: self.slide,
            // Autostep is implemented by `try_autostep`.
            autostep: None,
            max_slope_climb_angle: self.max_slope_climb_angle,
            min_slope_slide_angle: self.min_slope_slide_angle,
            snap_to_ground: self.snap_to_ground.map(CharacterLength::Absolute),
            normal_nudge_factor: self.normal_nudge,
        }
    }
}

/// Read-back of the last controller step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterState {
    /// Touching walkable ground and not moving upward.
    pub grounded: bool,
    /// Grounded on a surface tilted more than about 2 degrees from `up`.
    pub on_slope: bool,
    /// Grounded on a slope steeper than `min_slope_slide_angle` and moving down it.
    pub sliding: bool,
    /// Ground surface normal (`up` when not grounded).
    pub ground_normal: Position,
    /// Application body the character stands on, if it is one.
    pub ground_body: Option<u64>,
    /// Pushed against a wall (surface steeper than `max_slope_climb_angle`) this step.
    pub wall_contact: bool,
    /// Normal of the last wall touched, facing the character (zero until one was touched).
    pub wall_normal: Position,
    /// Total displacement applied this step, including platform motion.
    pub translation: Position,
    /// `translation / dt`.
    pub velocity: Position,
    /// Platform displacement per second included in `velocity`.
    pub ground_velocity: Position,
    /// Speed along `up` integrated by gravity and jumps.
    pub vertical_speed: f32,
}

/// A change in a character's contact state.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum CharacterEventKind {
    /// Became grounded; `impact_speed` is the downward speed (m/s) at touchdown.
    Grounded {
        /// Downward speed at touchdown in m/s.
        impact_speed: f32,
    },
    /// Stopped touching the ground.
    LeftGround,
    /// Started touching a wall.
    WallStart {
        /// Wall normal, pointing away from the wall.
        normal: Position,
    },
    /// Stopped touching a wall.
    WallStop {
        /// Normal of the wall it left.
        normal: Position,
    },
}
/// An event of character `id`, in step order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterEvent {
    /// Character (body) ID.
    pub id: u64,
    /// What happened.
    pub kind: CharacterEventKind,
}

struct Ground {
    body: u64,
    local: Position,
}
struct Controller {
    desc: CharacterDesc,
    velocity: Position,
    vertical: f32,
    state: CharacterState,
    ground: Option<Ground>,
    /// Grounded on a slope steeper than `min_slope_slide_angle`.
    steep: bool,
    wall_timer: f32,
}
#[derive(Default)]
struct Characters {
    map: BTreeMap<u64, Controller>,
    events: Vec<CharacterEvent>,
    dropped: u64,
}
impl Extension for Characters {
    fn order(&self) -> u16 {
        20
    }
    fn pre_step(&mut self, core: &mut Core, dt: f32) -> Result<()> {
        let ids: Vec<u64> = self.map.keys().copied().collect();
        for id in ids {
            if let Some(controller) = self.map.get_mut(&id) {
                for kind in step_one(core, id, controller, dt)? {
                    if self.events.len() < MAX_CHARACTER_EVENTS {
                        self.events.push(CharacterEvent { id, kind });
                    } else {
                        self.dropped += 1;
                    }
                }
            }
        }
        Ok(())
    }
    fn body_removed(&mut self, _core: &mut Core, id: u64) {
        self.map.remove(&id);
        for controller in self.map.values_mut() {
            if controller.ground.as_ref().is_some_and(|g| g.body == id) {
                controller.ground = None;
            }
        }
    }
}

fn debug_characters(world: &World, sink: &mut DebugSink) {
    let Some(table) = world.extension::<Characters>() else {
        return;
    };
    for (&id, c) in &table.map {
        let Ok(body) = world.core.body(id) else {
            continue;
        };
        let origin = body.translation();
        sink.anchor(id, "character", origin.to_array());
        let tip =
            |direction: Position, length: f32| (origin + vector(direction) * length).to_array();
        if c.state.grounded {
            sink.line(
                origin.to_array(),
                tip(c.state.ground_normal, 0.75),
                [0.2, 0.9, 0.3, 1.],
            );
        }
        if c.state.wall_contact {
            sink.line(
                origin.to_array(),
                tip(c.state.wall_normal, 0.75),
                [0.95, 0.3, 0.2, 1.],
            );
        }
    }
}

impl World {
    /// Turns kinematic body `id` into a character controller. Its collider is the character
    /// shape; capsules (Y-axis, so `up` should stay +Y unless the shape is rotated), balls
    /// and boxes work best.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when [`CharacterDesc::validate`] fails, [`Error::NotFound`] for an
    /// unknown body, [`Error::WrongBodyKind`] when it is not kinematic and
    /// [`Error::AlreadyExists`] when it is already a character.
    pub fn insert_character(&mut self, id: u64, desc: CharacterDesc) -> Result<()> {
        let desc = desc.validate()?;
        if !self.core.body(id)?.is_kinematic() {
            return Err(Error::WrongBodyKind("character requires a kinematic body"));
        }
        self.add_debug_contributor("character", debug_characters);
        let (_, table) = self.extension_mut::<Characters>();
        if table.map.contains_key(&id) {
            return Err(Error::AlreadyExists("body is already a character"));
        }
        let mut zero = Position::default();
        zero.fill(0.);
        table.map.insert(
            id,
            Controller {
                desc,
                velocity: zero,
                vertical: 0.,
                state: CharacterState {
                    grounded: false,
                    on_slope: false,
                    sliding: false,
                    ground_normal: desc.up,
                    ground_body: None,
                    wall_contact: false,
                    wall_normal: zero,
                    translation: zero,
                    velocity: zero,
                    ground_velocity: zero,
                    vertical_speed: 0.,
                },
                ground: None,
                steep: false,
                wall_timer: 0.,
            },
        );
        Ok(())
    }
    /// Stops controlling `id`; the body stays a plain kinematic body.
    pub fn remove_character(&mut self, id: u64) -> bool {
        let (_, table) = self.extension_mut::<Characters>();
        table.map.remove(&id).is_some()
    }
    /// Whether body `id` is a character.
    pub fn is_character(&self, id: u64) -> bool {
        self.extension::<Characters>()
            .is_some_and(|t| t.map.contains_key(&id))
    }
    /// Settings of character `id` (validated, `up` normalized).
    pub fn character_desc(&self, id: u64) -> Option<CharacterDesc> {
        Some(self.extension::<Characters>()?.map.get(&id)?.desc)
    }
    /// Replaces the settings of an existing character, keeping its velocity and state.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when [`CharacterDesc::validate`] fails and [`Error::NotFound`] when
    /// `id` is not a character.
    pub fn set_character_desc(&mut self, id: u64, desc: CharacterDesc) -> Result<()> {
        let desc = desc.validate()?;
        self.character_mut(id)?.desc = desc;
        Ok(())
    }
    fn character_mut(&mut self, id: u64) -> Result<&mut Controller> {
        let (_, table) = self.extension_mut::<Characters>();
        table
            .map
            .get_mut(&id)
            .ok_or(Error::NotFound("unknown character"))
    }
    /// Teleports character `id` to `position` (world space) without sweeping: the body and its
    /// next kinematic target move at once, and the controller forgets what it knew of the old
    /// place - ground, platform, wall contact and vertical speed - so the next step starts
    /// from rest. The desired velocity is kept. No events are emitted for the reset.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a non-finite position and [`Error::NotFound`] when `id` is not
    /// a character.
    pub fn set_character_position(&mut self, id: u64, position: Position) -> Result<()> {
        if !crate::finite(&position) {
            return Err(Error::Invalid("invalid character position"));
        }
        if !self.is_character(id) {
            return Err(Error::NotFound("unknown character"));
        }
        let target = vector(position);
        let body = self.core.body_mut(id)?;
        body.set_translation(target, true);
        body.set_next_kinematic_translation(target);
        let controller = self.character_mut(id)?;
        let up = controller.desc.up;
        let mut zero = Position::default();
        zero.fill(0.);
        controller.vertical = 0.;
        controller.ground = None;
        controller.steep = false;
        controller.wall_timer = 0.;
        controller.state = CharacterState {
            grounded: false,
            on_slope: false,
            sliding: false,
            ground_normal: up,
            ground_body: None,
            wall_contact: false,
            wall_normal: zero,
            translation: zero,
            velocity: zero,
            ground_velocity: zero,
            vertical_speed: 0.,
        };
        Ok(())
    }
    /// Desired velocity (m/s, world space) applied every step until changed. Gravity and
    /// jumps are added on top along `up`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a non-finite or too fast velocity and [`Error::NotFound`] when
    /// `id` is not a character.
    pub fn set_character_velocity(&mut self, id: u64, velocity: Position) -> Result<()> {
        if !crate::finite(&velocity) || vector(velocity).length() > 1e5 {
            return Err(Error::Invalid("invalid character velocity"));
        }
        self.character_mut(id)?.velocity = velocity;
        Ok(())
    }
    /// Equivalent to [`World::set_character_velocity`] with `translation / dt`.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a non-positive `dt` or an invalid translation, and the errors
    /// of [`World::set_character_velocity`].
    pub fn move_character(&mut self, id: u64, translation: Position, dt: f32) -> Result<()> {
        if !dt.is_finite() || dt <= 0. || !crate::finite(&translation) {
            return Err(Error::Invalid("invalid character movement"));
        }
        self.set_character_velocity(id, (vector(translation) / dt).to_array())
    }
    /// Sets the speed along `up` (m/s); the character leaves the ground on its next step.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a speed outside `0..=1000` and [`Error::NotFound`] when `id`
    /// is not a character.
    pub fn character_jump(&mut self, id: u64, speed: f32) -> Result<()> {
        if !speed.is_finite() || !(0. ..=1000.).contains(&speed) {
            return Err(Error::Invalid("invalid jump speed"));
        }
        self.character_mut(id)?.vertical = speed;
        Ok(())
    }
    /// Read-back of character `id` after the last step.
    pub fn character_state(&self, id: u64) -> Option<CharacterState> {
        Some(self.extension::<Characters>()?.map.get(&id)?.state)
    }
    /// Characters in ascending id order.
    pub fn character_ids(&self) -> Vec<u64> {
        self.extension::<Characters>()
            .map_or_else(Vec::new, |t| t.map.keys().copied().collect())
    }
    /// Takes the events collected since the last drain (at most [`MAX_CHARACTER_EVENTS`]).
    pub fn drain_character_events(&mut self) -> Vec<CharacterEvent> {
        let (_, table) = self.extension_mut::<Characters>();
        std::mem::take(&mut table.events)
    }
    /// Events dropped because the buffer was full.
    pub fn dropped_character_events(&self) -> u64 {
        self.extension::<Characters>().map_or(0, |t| t.dropped)
    }
}
