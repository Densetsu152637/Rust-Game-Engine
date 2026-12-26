//! CPU comparison of fixed and adaptive native region skinning.

#[path = "opt_boss_lod/creature.rs"]
mod creature;

use bevy_ecs::prelude::*;
use engine_project_core::{GeometryOverride, MeshRenderer, content::Mesh};
use engine_project_sim::simulation::{
    PhysicsBody3D,
    region_lod::{Counts, Level, Region, RegionSkin},
};
use engine_replay::{Conditions, Sample, Variant, compare};
use serde_json::json;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const FRAMES: usize = 41;

fn actor(world: &mut World) -> Entity {
    let renderer = MeshRenderer {
        version: 1,
        mesh: "dragon".into(),
        texture: Some("scales".into()),
    };
    world.spawn((renderer, PhysicsBody3D::default())).id()
}

// Check every seam and hash four intervals common to every resolution.
// These positions and markings must be identical even through a topology switch.
fn signature(mesh: &Mesh, counts: &Counts, full: bool) -> u64 {
    let (sides, rows) = if full { (256, 1280) } else { (32, 40) };
    let mut hasher = DefaultHasher::new();
    let mut start = 0;
    for (index, &detail) in counts.levels.iter().enumerate() {
        let height = [if full { 80 } else { 8 }, rows / 2, rows][detail];
        let stride = sides + 1;
        let end = start + height * stride;
        let next = end + stride + (height / 10) * (sides / 8);
        if index < 2 {
            assert_eq!(
                mesh.vertices[end..end + stride],
                mesh.vertices[next..next + stride]
            );
            assert_eq!(
                mesh.normals[end..end + stride],
                mesh.normals[next..next + stride]
            );
        }
        for ring in (start..=end).step_by(height * stride / 4) {
            for vertex in &mesh.vertices[ring..ring + stride] {
                vertex.position.map(f32::to_bits).hash(&mut hasher);
                vertex.color.map(f32::to_bits).hash(&mut hasher);
            }
        }
        start = next;
    }
    assert_eq!(start, mesh.vertices.len());
    assert_eq!(mesh.indices.len(), counts.shadow_triangles * 3);
    hasher.finish()
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let interval = if std::env::args().any(|arg| arg == "--half-rate") {
        2
    } else {
        1
    };
    let name = if full { "full" } else { "smoke" };
    let mut conditions = Conditions::new(
        &format!("sea dragon {name}, fixed vs adaptive, pose interval {interval}"),
        creature::SEED,
        [0; 2],
        "approach face, orbit to tail and back, retreat",
    );
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let traces = RefCell::new(Vec::new());
    let report = compare(conditions, FRAMES, |variant| {
        let mut world = World::new();
        let owner = actor(&mut world);
        let mut skin = RegionSkin::new(owner, creature::regions(full)).unwrap();
        let traces = &traces;
        traces.borrow_mut().push(Vec::with_capacity(FRAMES));
        move |frame| {
            let eye = (variant == Variant::Candidate).then(|| creature::eye(frame));
            let palette = creature::pose(frame / interval * interval);
            let start = Instant::now();
            let counts = skin.publish(&mut world, &palette, eye).unwrap();
            let elapsed = start.elapsed();
            let mesh = &world.get::<GeometryOverride>(owner).unwrap().0;
            let state = signature(mesh, &counts, full);
            let work = counts.deformed_vertices as u64;
            traces.borrow_mut().last_mut().unwrap().push(counts);
            Sample {
                state,
                simulation_ns: u64::try_from(elapsed.as_nanos()).ok(),
                work: Some(work),
                ..Sample::default()
            }
        }
    })?;
    let traces = traces.into_inner();
    let source = traces[0][0].shadow_triangles;
    assert!(!full || source >= 2_000_000);
    let result = json!({
        "source_triangles": source,
        "report": report,
        "geometry_by_run": &traces[2..],
    });
    println!("{result}");
    Ok(())
}

#[cfg(test)]
#[path = "opt_boss_lod/tests.rs"]
mod tests;
