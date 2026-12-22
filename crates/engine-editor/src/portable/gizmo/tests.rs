use super::super::viewport::{ViewMath, ViewNavigation};
use super::*;

fn rect() -> egui::Rect {
    egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 360.0))
}
fn view2d() -> ViewMath {
    ViewMath::new(&ViewNavigation::default(), rect()).unwrap()
}
fn snapping(on: bool) -> Snapping {
    Snapping {
        enabled: on,
        translate_step: 0.5,
        rotate_degrees: 15.0,
        scale_step: 0.25,
    }
}
fn start(position: [f32; 3], rotation: Quat, parent: Mat4) -> EntityStart {
    let local = Transform {
        version: 1,
        position,
        rotation: rotation.to_array(),
        scale: [1.0; 3],
    };
    let local_matrix =
        Mat4::from_scale_rotation_translation(Vec3::ONE, rotation, Vec3::from_array(position));
    EntityStart {
        id: "e".into(),
        local,
        world: parent * local_matrix,
        parent_world: parent,
    }
}
fn drag(view: &ViewMath, gesture: &mut Gesture, to: Pos2, snapping: &Snapping) -> Delta {
    gesture.delta(&view.ray(to), to, view, snapping).unwrap()
}
fn begin(view: &ViewMath, handle: Handle, mode: GizmoMode, basis: Basis, at: Pos2) -> Gesture {
    Gesture::begin(handle, mode, basis, &view.ray(at), at, view).unwrap()
}

#[test]
fn projection_and_ray_round_trip_in_2d_and_3d() {
    let view = view2d();
    let point = view.project(Vec3::new(2.0, 1.0, 0.0)).unwrap();
    assert!((point.x - (320.0 + 32.0)).abs() < 1e-3 && (point.y - (180.0 - 16.0)).abs() < 1e-3);
    let ray = view.ray(point);
    let hit = plane_hit(Vec3::ZERO, Vec3::Z, &ray).unwrap();
    assert!((hit - Vec3::new(2.0, 1.0, 0.0)).length() < 1e-3);
    let nav = ViewNavigation {
        three_dimensional: true,
        yaw: 0.4,
        pitch: -0.3,
        ..Default::default()
    };
    let view = ViewMath::new(&nav, rect()).unwrap();
    let target = Vec3::new(1.0, 0.5, -2.0);
    let ray = view.ray(view.project(target).unwrap());
    let t = (target - ray.origin).dot(ray.dir);
    assert!((ray.origin + ray.dir * t - target).length() < 1e-3);
}

#[test]
fn axis_translate_follows_the_pointer_and_snaps() {
    let view = view2d();
    let basis = Basis::world(Vec3::ZERO);
    let tip = view.project(Vec3::new(5.0, 0.0, 0.0)).unwrap();
    let mut gesture = begin(&view, Handle::Axis(0), GizmoMode::Translate, basis, tip);
    // 40 px at 16 px/unit = 2.5 units; y motion is constrained away.
    let Delta::Translate(vector) = drag(
        &view,
        &mut gesture,
        tip + egui::vec2(40.0, 25.0),
        &snapping(false),
    ) else {
        panic!()
    };
    assert!(
        (vector - Vec3::new(2.5, 0.0, 0.0)).length() < 1e-4,
        "{vector}"
    );
    let Delta::Translate(vector) = drag(
        &view,
        &mut gesture,
        tip + egui::vec2(35.0, 0.0),
        &snapping(true),
    ) else {
        panic!()
    };
    assert!((vector.x - 2.0).abs() < 1e-4 && vector.y == 0.0, "{vector}");
    // A positive half step rounds up: 36/16 = 2.25 -> 2.5.
    let Delta::Translate(vector) = drag(
        &view,
        &mut gesture,
        tip + egui::vec2(36.0, 0.0),
        &snapping(true),
    ) else {
        panic!()
    };
    assert!((vector.x - 2.5).abs() < 1e-4);
}

#[test]
fn plane_translate_moves_in_the_plane_and_snaps_each_axis() {
    let edge_on = ViewMath::new(
        &ViewNavigation {
            three_dimensional: true,
            ..Default::default()
        },
        rect(),
    )
    .unwrap();
    let press = edge_on.project(Vec3::new(0.3, 0.0, 0.3)).unwrap();
    assert!(
        Gesture::begin(
            Handle::Plane(1),
            GizmoMode::Translate,
            Basis::world(Vec3::ZERO),
            &edge_on.ray(press),
            press,
            &edge_on
        )
        .is_none()
    );
    let nav = ViewNavigation {
        three_dimensional: true,
        pitch: -0.4,
        ..Default::default()
    };
    let view = ViewMath::new(&nav, rect()).unwrap();
    let basis = Basis::world(Vec3::ZERO);
    let start = view.project(Vec3::new(0.3, 0.0, 0.3)).unwrap();
    let mut gesture = begin(&view, Handle::Plane(1), GizmoMode::Translate, basis, start);
    let goal = view.project(Vec3::new(1.3, 0.0, -0.7)).unwrap();
    let Delta::Translate(v) = drag(&view, &mut gesture, goal, &snapping(false)) else {
        panic!()
    };
    assert!((v - Vec3::new(1.0, 0.0, -1.0)).length() < 1e-3, "{v}");
    let goal = view.project(Vec3::new(1.2, 0.0, -0.3)).unwrap();
    let Delta::Translate(v) = drag(&view, &mut gesture, goal, &snapping(true)) else {
        panic!()
    };
    assert!((v - Vec3::new(1.0, 0.0, -0.5)).length() < 1e-3, "{v}");
}

#[test]
fn rotate_ring_measures_angle_and_snaps_to_degrees() {
    let view = view2d();
    let basis = Basis::world(Vec3::ZERO);
    let start = view.project(Vec3::new(4.0, 0.0, 0.0)).unwrap();
    let mut gesture = begin(&view, Handle::Ring(2), GizmoMode::Rotate, basis, start);
    // 40 degrees counter-clockwise about +Z.
    let to = view
        .project(Vec3::new(
            4.0 * 40f32.to_radians().cos(),
            4.0 * 40f32.to_radians().sin(),
            0.0,
        ))
        .unwrap();
    let Delta::Rotate { axis, radians } = drag(&view, &mut gesture, to, &snapping(false)) else {
        panic!()
    };
    assert_eq!(axis, Vec3::Z);
    assert!(
        (radians.to_degrees() - 40.0).abs() < 1e-2,
        "{}",
        radians.to_degrees()
    );
    let Delta::Rotate { radians, .. } = drag(&view, &mut gesture, to, &snapping(true)) else {
        panic!()
    };
    assert!(
        (radians.to_degrees() - 45.0).abs() < 1e-2,
        "{}",
        radians.to_degrees()
    );
}

#[test]
fn scale_axis_and_uniform_factors_snap() {
    let view = view2d();
    let basis = Basis::world(Vec3::ZERO);
    let length = GIZMO_PIXELS / 16.0;
    let tip = view.project(Vec3::new(length, 0.0, 0.0)).unwrap();
    let mut gesture = begin(&view, Handle::Axis(0), GizmoMode::Scale, basis, tip);
    let Delta::Scale { axis, factor } = drag(
        &view,
        &mut gesture,
        tip + egui::vec2(45.0, 0.0),
        &snapping(false),
    ) else {
        panic!()
    };
    assert_eq!(axis, Some(Vec3::X));
    assert!((factor - 1.5).abs() < 1e-4, "{factor}");
    let Delta::Scale { factor, .. } = drag(
        &view,
        &mut gesture,
        tip + egui::vec2(40.0, 0.0),
        &snapping(true),
    ) else {
        panic!()
    };
    assert!((factor - 1.5).abs() < 1e-4, "{factor}");
    let centre = Pos2::new(320.0, 180.0);
    let mut uniform = begin(&view, Handle::Uniform, GizmoMode::Scale, basis, centre);
    let Delta::Scale { axis, factor } = drag(
        &view,
        &mut uniform,
        centre + egui::vec2(100.0, 0.0),
        &snapping(true),
    ) else {
        panic!()
    };
    assert_eq!(axis, None);
    assert!((factor - 1.5).abs() < 1e-4, "{factor}");
}

#[test]
fn hit_testing_prefers_centre_then_nearest_handle() {
    let view = view2d();
    let basis = Basis::world(Vec3::ZERO);
    let centre = Pos2::new(320.0, 180.0);
    assert_eq!(
        hit_test(GizmoMode::Translate, &basis, &view, centre),
        Some(Handle::Free)
    );
    assert_eq!(
        hit_test(GizmoMode::Scale, &basis, &view, centre),
        Some(Handle::Uniform)
    );
    assert_eq!(
        hit_test(
            GizmoMode::Translate,
            &basis,
            &view,
            centre + egui::vec2(60.0, 2.0)
        ),
        Some(Handle::Axis(0))
    );
    assert_eq!(
        hit_test(
            GizmoMode::Translate,
            &basis,
            &view,
            centre + egui::vec2(40.0, -40.0)
        ),
        Some(Handle::Plane(2))
    );
    assert_eq!(
        hit_test(
            GizmoMode::Translate,
            &basis,
            &view,
            centre + egui::vec2(-200.0, 100.0)
        ),
        None
    );
    let ring = GIZMO_PIXELS * 0.85;
    assert_eq!(
        hit_test(
            GizmoMode::Rotate,
            &basis,
            &view,
            centre + egui::vec2(ring, 0.0)
        ),
        Some(Handle::Ring(2))
    );
}

#[test]
fn snapped_noop_preserves_authored_transform_bits() {
    let mut entity = start([2.0, 3.0, 0.0], Quat::IDENTITY, Mat4::IDENTITY);
    entity.local.rotation = [0.0, 0.0, 0.6, 0.79999];
    for delta in [
        Delta::Translate(Vec3::ZERO),
        Delta::Rotate {
            axis: Vec3::Z,
            radians: 0.0,
        },
        Delta::Scale {
            axis: None,
            factor: 1.0,
        },
    ] {
        assert_eq!(
            apply(&delta, Vec3::ZERO, &[entity.clone()], false),
            vec![entity.local.clone()]
        );
    }
}
#[test]
fn world_vs_local_translate_on_a_rotated_parent() {
    let parent = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let child = start([1.0, 0.0, 0.0], Quat::IDENTITY, parent);
    // World +2 X is local -2 Y under a 90 degree parent.
    let world = apply(
        &Delta::Translate(Vec3::new(2.0, 0.0, 0.0)),
        child.world.w_axis.truncate(),
        std::slice::from_ref(&child),
        false,
    );
    assert!(
        (Vec3::from_array(world[0].position) - Vec3::new(1.0, -2.0, 0.0)).length() < 1e-5,
        "{:?}",
        world[0].position
    );
    // Local X of the child points along world +Y.
    let basis = Basis::new(
        GizmoSpace::Local,
        child.world.w_axis.truncate(),
        Some(&child.world),
    );
    assert!((basis.axes[0] - Vec3::Y).length() < 1e-5);
    let local = apply(
        &Delta::Translate(basis.axes[0] * 2.0),
        basis.pivot,
        std::slice::from_ref(&child),
        false,
    );
    assert!(
        (Vec3::from_array(local[0].position) - Vec3::new(3.0, 0.0, 0.0)).length() < 1e-5,
        "{:?}",
        local[0].position
    );
    assert_eq!(
        Basis::new(GizmoSpace::World, Vec3::ZERO, Some(&child.world)).axes[0],
        Vec3::X
    );
}

#[test]
fn rotate_and_scale_apply_to_local_components() {
    let parent = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let child = start([0.0; 3], Quat::IDENTITY, parent);
    // A world-Z turn commutes with the parent's Z rotation.
    let turned = apply(
        &Delta::Rotate {
            axis: Vec3::Z,
            radians: std::f32::consts::FRAC_PI_2,
        },
        Vec3::ZERO,
        std::slice::from_ref(&child),
        true,
    );
    let expected = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    assert!(Quat::from_array(turned[0].rotation).angle_between(expected) < 1e-5);
    // A world-X scale on a child whose local Y lies along world X scales local Y.
    let scaled = apply(
        &Delta::Scale {
            axis: Some(Vec3::X),
            factor: 2.0,
        },
        Vec3::ZERO,
        std::slice::from_ref(&child),
        true,
    );
    assert_eq!(scaled[0].scale, [1.0, 2.0, 1.0]);
    let uniform = apply(
        &Delta::Scale {
            axis: None,
            factor: 3.0,
        },
        Vec3::ZERO,
        std::slice::from_ref(&child),
        false,
    );
    assert_eq!(uniform[0].scale, [3.0, 3.0, 1.0]);
}

#[test]
fn multi_selection_rotates_and_scales_about_the_pivot() {
    let a = start([1.0, 0.0, 0.0], Quat::IDENTITY, Mat4::IDENTITY);
    let b = EntityStart {
        id: "b".into(),
        ..start([-1.0, 0.0, 0.0], Quat::IDENTITY, Mat4::IDENTITY)
    };
    let turned = apply(
        &Delta::Rotate {
            axis: Vec3::Z,
            radians: std::f32::consts::FRAC_PI_2,
        },
        Vec3::ZERO,
        &[a.clone(), b.clone()],
        true,
    );
    assert!((Vec3::from_array(turned[0].position) - Vec3::Y).length() < 1e-5);
    assert!((Vec3::from_array(turned[1].position) + Vec3::Y).length() < 1e-5);
    let scaled = apply(
        &Delta::Scale {
            axis: None,
            factor: 2.0,
        },
        Vec3::ZERO,
        &[a, b],
        true,
    );
    assert_eq!(scaled[0].position, [2.0, 0.0, 0.0]);
    assert_eq!(scaled[1].position, [-2.0, 0.0, 0.0]);
}

#[test]
fn rotation_accumulates_past_half_a_turn() {
    let view = view2d();
    let basis = Basis::world(Vec3::ZERO);
    let start = view.project(Vec3::new(4.0, 0.0, 0.0)).unwrap();
    let mut gesture = begin(&view, Handle::Ring(2), GizmoMode::Rotate, basis, start);
    let mut last = 0.0;
    for degrees in [60.0f32, 120.0, 180.0, 240.0] {
        let to = view
            .project(Vec3::new(
                4.0 * degrees.to_radians().cos(),
                4.0 * degrees.to_radians().sin(),
                0.0,
            ))
            .unwrap();
        let Delta::Rotate { radians, .. } = drag(&view, &mut gesture, to, &snapping(false)) else {
            panic!()
        };
        last = radians.to_degrees();
    }
    assert!((last - 240.0).abs() < 0.1, "{last}");
}
