//! One controller step: gravity, the swept move with pushes, walls and ceilings, autostep,
//! the ground probe and the state and events that follow.
use super::*;
use rapier::control::{CharacterCollision, EffectiveCharacterMovement};
use rapier::parry::query::ShapeCastOptions;
use rapier::pipeline::{QueryFilter as RapierFilter, QueryFilterFlags, QueryPipeline};

fn angle_from_up(normal: Vector, up: Vector) -> f32 {
    normal.dot(up).clamp(-1., 1.).acos()
}

/// Displacement of the remembered ground point over the coming step.
fn platform_displacement(core: &Core, ground: Option<&Ground>, dt: f32) -> Vector {
    let Some(ground) = ground else {
        return Vector::ZERO;
    };
    let Ok(body) = core.body(ground.body) else {
        return Vector::ZERO;
    };
    let local = vector(ground.local);
    let now = body.position().transform_point(local);
    if body.is_kinematic() {
        body.next_position().transform_point(local) - now
    } else if body.is_dynamic() {
        body.velocity_at_point(now) * dt
    } else {
        Vector::ZERO
    }
}

/// Shape, pose and filter of one character for the casts of a step.
struct Sweep {
    pose: Pose,
    shape: SharedShape,
    filter: RapierFilter<'static>,
    controller: KinematicCharacterController,
}
impl Sweep {
    /// Read-only scene queries with `filter`.
    fn queries<'a>(&self, core: &'a Core, filter: RapierFilter<'a>) -> QueryPipeline<'a> {
        let rapier = &core.rapier;
        rapier.broad_phase.as_query_pipeline(
            rapier.narrow_phase.query_dispatcher(),
            &rapier.bodies,
            &rapier.colliders,
            filter,
        )
    }
}

pub(super) fn step_one(
    core: &mut Core,
    id: u64,
    c: &mut Controller,
    dt: f32,
) -> Result<Vec<CharacterEventKind>> {
    let entry = core.entry(id)?;
    let (pose, shape, groups) = {
        let body = core.body(id)?;
        let collider = core
            .rapier
            .colliders
            .get(entry.collider)
            .ok_or(Error::NotFound("unknown body"))?;
        (
            *body.position(),
            collider.shared_shape().clone(),
            collider.collision_groups(),
        )
    };
    let sweep = Sweep {
        pose,
        shape,
        filter: RapierFilter::new()
            .exclude_rigid_body(entry.body)
            .exclude_sensors()
            .groups(groups),
        controller: c.desc.controller(),
    };
    let up = sweep.controller.up;
    apply_gravity(core, c, up, dt);
    let rising = c.vertical > 0.;
    let platform = platform_displacement(core, c.ground.as_ref(), dt);
    let desired = (vector(c.velocity) + up * c.vertical) * dt;
    let (movement, collisions) = move_and_push(core, &sweep, c.desc.push_mass, desired, dt);
    let mut translation = movement.translation;
    let (wall, hit_ceiling) = walls_and_ceiling(&collisions, up, c.desc.max_slope_climb_angle);
    if hit_ceiling && c.vertical > 0. {
        c.vertical = 0.;
    }
    // Own autostep (see `try_autostep`) when blocked by a wall while on the ground.
    if let (Some(step), Some(_), true) = (c.desc.autostep, wall, movement.grounded && !rising) {
        let mut step_filter = sweep.filter;
        if !step.include_dynamic_bodies {
            step_filter.flags |= QueryFilterFlags::EXCLUDE_DYNAMIC;
        }
        let queries = sweep.queries(core, step_filter);
        let reached = Pose::from_translation(translation) * pose;
        if let Some(extra) = try_autostep(
            &queries,
            &*sweep.shape,
            &reached,
            desired - translation,
            &c.desc,
            step,
        ) {
            translation += extra;
        }
    }
    let (ground_normal, ground) = if movement.grounded {
        probe_ground(core, &sweep, translation, c.desc.offset)
    } else {
        (up, None)
    };
    let outcome = Outcome {
        grounded: movement.grounded && !rising,
        ground_normal,
        ground,
        wall,
        translation,
        platform,
    };
    let out = finish_step(c, outcome, dt);
    let total = translation + platform;
    let body = core.body_mut(id)?;
    let target = body.translation() + total;
    body.set_next_kinematic_translation(target);
    Ok(out)
}

/// Integrates gravity into the vertical speed.
///
/// A character standing on walkable ground is held there by snapping, not by a gravity
/// push. Pushing into the ground every step makes Rapier resolve a hit each time, which
/// double counts kinematic platform motion (see the module docs) and, in 2D, can drop the
/// whole horizontal movement when float noise tilts the contact normal (its 2D slope
/// handling keeps no horizontal tangent). Steep slopes still get gravity so they slide.
fn apply_gravity(core: &Core, c: &mut Controller, up: Vector, dt: f32) {
    if c.state.grounded && !c.steep && c.vertical <= 0. {
        c.vertical = 0.;
    } else {
        let gravity_up = core.rapier.gravity.dot(up) * c.desc.gravity_scale;
        c.vertical = (c.vertical + gravity_up * dt).clamp(-MAX_VERTICAL_SPEED, MAX_VERTICAL_SPEED);
    }
}

/// Moves the character shape by `desired` and pushes the dynamic bodies it hit.
fn move_and_push(
    core: &mut Core,
    sweep: &Sweep,
    push_mass: f32,
    desired: Vector,
    dt: f32,
) -> (EffectiveCharacterMovement, Vec<CharacterCollision>) {
    let mut collisions: Vec<CharacterCollision> = Vec::new();
    let movement = {
        let queries = sweep.queries(core, sweep.filter);
        sweep
            .controller
            .move_shape(dt, &queries, &*sweep.shape, &sweep.pose, desired, |hit| {
                collisions.push(hit);
            })
    };
    if push_mass > 0. && !collisions.is_empty() {
        let rapier = &mut core.rapier;
        let mut queries = rapier.broad_phase.as_query_pipeline_mut(
            rapier.narrow_phase.query_dispatcher(),
            &mut rapier.bodies,
            &mut rapier.colliders,
            sweep.filter,
        );
        sweep.controller.solve_character_collision_impulses(
            dt,
            &mut queries,
            &*sweep.shape,
            push_mass,
            &collisions,
        );
    }
    (movement, collisions)
}

/// Wall normal (if any) and whether a ceiling was hit, from the collisions of this move.
fn walls_and_ceiling(
    collisions: &[CharacterCollision],
    up: Vector,
    max_climb: f32,
) -> (Option<Vector>, bool) {
    let mut wall = None;
    let mut hit_ceiling = false;
    for collision in collisions {
        let normal = collision.hit.normal1;
        let facing = normal.dot(up);
        if facing < -0.5 {
            hit_ceiling = true;
        }
        if facing > CEILING_DOT && angle_from_up(normal, up) >= max_climb {
            wall = Some(normal);
        }
    }
    (wall, hit_ceiling)
}

/// Ground normal and the ground point remembered for platform riding, found by a short
/// cast down from the pose reached after `translation`.
fn probe_ground(
    core: &Core,
    sweep: &Sweep,
    translation: Vector,
    offset: f32,
) -> (Vector, Option<Ground>) {
    let up = sweep.controller.up;
    let moved = Pose::from_translation(translation) * sweep.pose;
    let queries = sweep.queries(core, sweep.filter);
    let hit = queries.cast_shape(
        &moved,
        -up,
        &*sweep.shape,
        ShapeCastOptions {
            target_distance: 0.,
            stop_at_penetration: false,
            max_time_of_impact: offset + GROUND_PROBE,
            compute_impact_geometry_on_penetration: true,
        },
    );
    let Some((handle, hit)) = hit else {
        return (up, None);
    };
    let mut ground = None;
    if let Some(body_id) = core.collider_body_id(handle)
        && let Ok(body) = core.body(body_id)
    {
        let local = body.position().inverse_transform_point(hit.witness1);
        ground = Some(Ground {
            body: body_id,
            local: local.to_array(),
        });
    }
    (hit.normal1, ground)
}

/// What one move found, for [`finish_step`].
struct Outcome {
    /// On walkable ground and not rising.
    grounded: bool,
    ground_normal: Vector,
    ground: Option<Ground>,
    wall: Option<Vector>,
    /// Own motion of the character, including autostep.
    translation: Vector,
    /// Displacement of the platform it stands on.
    platform: Vector,
}

/// Updates the controller state after a move and returns the contact events.
fn finish_step(c: &mut Controller, outcome: Outcome, dt: f32) -> Vec<CharacterEventKind> {
    let Outcome {
        grounded,
        ground_normal,
        ground,
        wall,
        translation,
        platform,
    } = outcome;
    let mut out = Vec::new();
    let up = vector(c.desc.up);
    let total = translation + platform;
    let slope_angle = angle_from_up(ground_normal, up);
    let on_slope = grounded && slope_angle > FLAT_ANGLE;
    c.steep = grounded && slope_angle > c.desc.min_slope_slide_angle;
    let sliding = c.steep && translation.dot(up) < 0.;
    let was = c.state;
    if grounded && !was.grounded {
        out.push(CharacterEventKind::Grounded {
            impact_speed: (-c.vertical).max(0.),
        });
    } else if !grounded && was.grounded {
        out.push(CharacterEventKind::LeftGround);
    }
    // Wall contact is held for a short time so a character pressed against a wall does not
    // flicker (the controller keeps a skin gap and some steps report no hit).
    c.wall_timer = if wall.is_some() {
        WALL_HOLD
    } else {
        (c.wall_timer - dt).max(0.)
    };
    let wall_contact = c.wall_timer > 0.;
    match (was.wall_contact, wall_contact, wall) {
        (false, true, Some(normal)) => out.push(CharacterEventKind::WallStart {
            normal: normal.to_array(),
        }),
        (true, false, _) => out.push(CharacterEventKind::WallStop {
            normal: was.wall_normal,
        }),
        _ => {}
    }
    if grounded && !c.steep {
        c.vertical = 0.;
    }
    c.ground = if grounded { ground } else { None };
    c.state = CharacterState {
        grounded,
        on_slope,
        sliding,
        ground_normal: ground_normal.to_array(),
        ground_body: c.ground.as_ref().map(|g| g.body),
        wall_contact,
        wall_normal: wall.map_or(was.wall_normal, |n| n.to_array()),
        translation: total.to_array(),
        velocity: (total / dt).to_array(),
        ground_velocity: (platform / dt).to_array(),
        vertical_speed: c.vertical,
    };
    out
}

/// Steps over a ledge the character is blocked by, returning the extra translation.
///
/// Rapier's own autostep is not used: it did not step reliably in tests (cause not isolated)
/// and its 2D wall test uses a signed angle so walls facing -x are never walls. This sweep
/// does the same job in three casts from the pose `at` where the character was stopped:
///
/// 1. up by `max_height` (shortened by a ceiling);
/// 2. forward by `min_width` at that height (a taller obstacle blocks it);
/// 3. down by the raised height, which must land on walkable ground. The step height is the
///    raised height minus the fall distance.
///
/// The character is then raised by the step height and nudged forward by at most
/// `min_width`; the rest of its motion continues on the next step.
fn try_autostep(
    queries: &QueryPipeline,
    shape: &dyn rapier::parry::shape::Shape,
    at: &Pose,
    remaining: Vector,
    desc: &CharacterDesc,
    step: Autostep,
) -> Option<Vector> {
    let up = vector(desc.up);
    let horizontal = remaining - up * remaining.dot(up);
    let length = horizontal.length();
    if length < 1e-5 {
        return None;
    }
    let direction = horizontal / length;
    let cast = |pose: &Pose, velocity: Vector, distance: f32, target: f32| {
        queries.cast_shape(
            pose,
            velocity,
            shape,
            ShapeCastOptions {
                target_distance: target,
                stop_at_penetration: false,
                max_time_of_impact: distance,
                compute_impact_geometry_on_penetration: true,
            },
        )
    };
    let reach = step.max_height + desc.offset;
    let raise = cast(at, up, reach, 0.).map_or(reach, |(_, hit)| hit.time_of_impact);
    if raise <= desc.offset {
        return None;
    }
    let raised = Pose::from_translation(up * raise) * *at;
    let width = step.min_width + desc.offset;
    if cast(&raised, direction, width, desc.offset).is_some() {
        return None;
    }
    let ahead = Pose::from_translation(direction * width) * raised;
    let (_, landing) = cast(&ahead, -up, raise, desc.offset)?;
    let height = raise - landing.time_of_impact;
    let walkable = landing.normal1.dot(up) >= desc.max_slope_climb_angle.cos();
    if landing.time_of_impact <= 1e-6 || height <= desc.offset * 0.5 || !walkable {
        return None;
    }
    Some(up * height + direction * length.min(width))
}
