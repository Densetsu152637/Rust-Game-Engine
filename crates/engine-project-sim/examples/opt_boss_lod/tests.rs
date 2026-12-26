use super::*;
use glam::Vec3;
use std::sync::Arc;

#[test]
fn mixed_detail_stays_watertight_on_one_body() {
    let mut world = World::new();
    let owner = actor(&mut world);
    let mut skin = RegionSkin::new(owner, creature::regions(false)).unwrap();
    let mut choices = Vec::new();
    for frame in 0..FRAMES {
        let pose = creature::pose(frame);
        let eye = Some(creature::eye(frame));
        let counts = skin.publish(&mut world, &pose, eye).unwrap();
        let mesh = &world.get::<GeometryOverride>(owner).unwrap().0;
        signature(mesh, &counts, false);
        assert_eq!(mesh.vertices.len(), counts.deformed_vertices);
        let size = mesh.vertices.len();
        assert!(mesh.indices.iter().all(|&i| (i as usize) < size));
        let body = world.get::<PhysicsBody3D>(owner).unwrap();
        assert_eq!(body, &PhysicsBody3D::default());
        choices.push(counts.levels);
    }
    assert_eq!(choices[0], [0, 0, 0]);
    assert_eq!(choices[8], [0, 1, 2]);
    assert_eq!(choices[20], [2, 1, 1]);
    assert_eq!(choices[40], [0, 0, 0]);
    skin.detach(&mut world);
    assert!(world.get::<GeometryOverride>(owner).is_none());
    assert!(world.get::<MeshRenderer>(owner).is_some());
}

#[test]
fn missing_levels_and_threshold_jitter_keep_a_stable_mesh() {
    let mut world = World::new();
    let owner = actor(&mut world);
    let mut regions = creature::regions(false);
    regions[0].detail = [None, None];
    regions[2].detail[1] = None;
    let mut skin = RegionSkin::new(owner, regions).unwrap();
    let pose = creature::pose(0);
    let reference = skin.publish(&mut world, &pose, None).unwrap();
    assert_eq!(reference.levels, [0, 2, 1]);
    for distance in [3.49, 3.51, 3.49, 3.6] {
        let eye = Some(Vec3::Z * distance);
        let counts = skin.publish(&mut world, &pose, eye).unwrap();
        assert_eq!(counts.transitions, 0);
    }
    let counts = skin.publish(&mut world, &pose, Some(Vec3::Z * 5.)).unwrap();
    assert_eq!(counts.levels, [0, 1, 1]);
    assert_eq!(counts.transitions, 1);
}

#[test]
fn bad_pose_never_partially_replaces_a_mesh_or_another_writer() {
    let mut world = World::new();
    let owner = actor(&mut world);
    let mut skin = RegionSkin::new(owner, creature::regions(false)).unwrap();
    let pose = creature::pose(1);
    skin.publish(&mut world, &pose, None).unwrap();
    let original = world.get::<GeometryOverride>(owner).unwrap().0.clone();
    assert!(skin.publish(&mut world, &pose[..3], None).is_err());
    let current = &world.get::<GeometryOverride>(owner).unwrap().0;
    assert!(Arc::ptr_eq(&original, current));
    let mut other = RegionSkin::new(owner, creature::regions(false)).unwrap();
    assert!(other.publish(&mut world, &pose, None).is_err());
    other.detach(&mut world);
    assert!(world.get::<GeometryOverride>(owner).is_some());
}

#[test]
fn malformed_indices_and_nonfinite_bands_fail_at_binding() {
    let mut world = World::new();
    let owner = actor(&mut world);
    let mut regions = creature::regions(false);
    regions[0].coarse.indices[0] = u32::MAX;
    assert!(RegionSkin::new(owner, regions).is_err());
    let mut regions = creature::regions(false);
    regions[0].distances[0] = f32::NAN;
    assert!(RegionSkin::new(owner, regions).is_err());
}
