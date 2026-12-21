use super::super::{BakeInput, BakeSettings, bake};
use super::*;

/// Two disjoint floors, so the start and goal land on different polygons.
fn two_islands() -> NavMesh {
    let mut input = BakeInput {
        vertices: vec![],
        triangles: vec![],
        obstacles: vec![],
        settings: BakeSettings {
            cell_size: 0.5,
            agent_radius: 0.3,
            ..Default::default()
        },
    };
    for (lo, hi) in [(0., 4.), (10., 14.)] {
        let n = input.vertices.len() as u32;
        input
            .vertices
            .extend([[lo, 0., 0.], [hi, 0., 0.], [hi, 0., 4.], [lo, 0., 4.]]);
        input
            .triangles
            .extend([[n, n + 1, n + 2], [n, n + 2, n + 3]]);
    }
    bake(&input).unwrap()
}

#[test]
fn assemble_route_reports_a_missing_link_as_not_found() {
    let mesh = two_islands();
    let query = QuerySettings {
        max_distance: 0.5,
        ..Default::default()
    };
    let start = mesh.nearest([2., 0., 2.], query).unwrap().unwrap();
    let goal = mesh.nearest([12., 0., 2.], query).unwrap().unwrap();
    assert_ne!(start.polygon, goal.polygon);
    // The search claims `goal` was reached from `start` over link 7, which no overlay holds.
    let mut previous = vec![(usize::MAX, None); mesh.polygon_count()];
    previous[goal.polygon] = (start.polygon, Some((7, true)));
    let result = mesh.assemble_route(start, goal, UNIT, &previous, None, query);
    assert!(
        matches!(result, Err(Error::NotFound("route link vanished"))),
        "{result:?}"
    );
}
