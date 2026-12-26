//! Per-frame cost of `Runtime::extract_scene_frame`, with the allocations of the
//! extracting thread.
//!
//! Run with `cargo bench -p engine-project --bench extraction`; it needs no GPU.
//! Every sample is one extraction and allocation figures are per extraction. Edits
//! to the world happen before the timer starts, and the extracted frame is dropped
//! after it stops.

use bevy_ecs::entity::Entity;
use divan::{AllocProfiler, Bencher};
use engine_project::rendering3d::MeshMaterial;
use engine_project::{
    ActionFrame, AuthoredId, MeshRenderer, Parent, Project, Runtime, SpriteRenderer, Transform,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use tempfile::TempDir;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

/// Extractions measured per benchmark case.
const FRAMES: u32 = 200;
/// Extracted entities per scene.
const SCENE_SIZES: [usize; 3] = [256, 4096, 16384];
/// One mesh in this many moves before every frame of `extract_moving`.
const MOVING_STRIDE: usize = 16;
/// One mesh in this many is a child of the scene's parent entity.
const CHILD_STRIDE: usize = 4;
/// Meshes at or beyond this X are outside the camera's view.
const OUTSIDE_X: f32 = 9000.0;
const DT: f32 = 1.0 / 60.0;

fn main() {
    divan::main();
}

/// A started runtime, its spawned entities and the project folder it was loaded from.
struct Rig {
    runtime: Runtime,
    spawned: Vec<Entity>,
    _project: TempDir,
}

impl Rig {
    /// A runtime of an authored scene that holds only `entities`.
    fn new(entities: Value) -> Self {
        let project = tempfile::tempdir().expect("project folder");
        let write = |name: &str, content: &str| {
            fs::write(project.path().join(name), content).expect("project file");
        };
        write(
            "mesh.cgmesh",
            "CGMESH 1\nvertex -1 -1 0 0 0\nvertex 1 -1 0 1 0\nvertex 0 1 0 0 1\n",
        );
        write("white.ppm", "P3\n1 1\n255\n255 255 255\n");
        write(
            "scene.json",
            &json!({"schema": 1, "scene_id": "scene", "entities": entities}).to_string(),
        );
        write(
            "project.json",
            &json!({"schema": 1, "name": "extraction-bench", "startup_scene": "scene.json",
            "assets": [
                {"id": "mesh", "kind": "mesh", "path": "mesh.cgmesh"},
                {"id": "texture", "kind": "texture", "path": "white.ppm"},
            ]})
            .to_string(),
        );
        let loaded = Project::load(project.path().join("project.json")).expect("valid project");
        let mut runtime = Runtime::new(loaded).expect("runtime");
        runtime.start().expect("started runtime");
        Self {
            runtime,
            spawned: Vec::new(),
            _project: project,
        }
    }

    /// `count` meshes under a 3D camera and a sun, every second one outside the view,
    /// already extracted once.
    fn meshes(count: usize) -> Self {
        let mut rig = Self::new(json!([
            {"id": "camera", "name": "Camera", "components": {
                "Transform": {"position": [0, 0, 6]}, "Camera3D": {}}},
            {"id": "sun", "name": "Sun", "components": {"DirectionalLight": {}}},
            {"id": "parent", "name": "Parent", "components": {"Transform": Transform::default()}},
        ]));
        let world = rig.runtime.app_mut().world_mut();
        for i in 0..count {
            let position = if i % 2 == 0 {
                grid_position(i / 2)
            } else {
                [OUTSIDE_X + i as f32, 0.0, 0.0]
            };
            let mut entity = world.spawn((
                authored_id(i),
                Transform {
                    position,
                    ..Transform::default()
                },
                MeshRenderer {
                    version: 1,
                    mesh: "mesh".into(),
                    texture: None,
                },
                MeshMaterial::default(),
            ));
            if i % CHILD_STRIDE == 0 {
                entity.insert(Parent("parent".into()));
            }
            rig.spawned.push(entity.id());
        }
        rig.settle();
        let stats = rig.runtime.extraction_stats();
        assert_eq!(
            (stats.meshes, stats.copied, stats.drawn),
            (count, count, count / 2),
            "first extraction: {stats:?}"
        );
        rig
    }

    /// `count` sprites under the default 2D camera, already extracted once.
    fn sprites(count: usize) -> Self {
        let mut rig = Self::new(json!([]));
        let world = rig.runtime.app_mut().world_mut();
        for i in 0..count {
            let sprite = world.spawn((
                authored_id(i),
                Transform {
                    position: grid_position(i),
                    ..Transform::default()
                },
                SpriteRenderer {
                    texture: "texture".into(),
                    ..SpriteRenderer::default()
                },
            ));
            rig.spawned.push(sprite.id());
        }
        assert_eq!(rig.settle(), count, "drawn sprites");
        rig
    }

    /// Tick once, extract the first frame and return how many sprites it draws.
    fn settle(&mut self) -> usize {
        self.runtime
            .tick(DT, ActionFrame::default())
            .expect("ticked runtime");
        let frame = self.runtime.extract_scene_frame().expect("first frame");
        frame.sprites.draws.len()
    }

    /// Move one mesh in `MOVING_STRIDE` and return how many moved.
    fn move_some(&mut self) -> usize {
        let world = self.runtime.app_mut().world_mut();
        let moving = self.spawned.iter().step_by(MOVING_STRIDE);
        let moved = moving.len();
        for &entity in moving {
            let mut transform = world.get_mut::<Transform>(entity).expect("mesh transform");
            transform.position[2] = 0.01 - transform.position[2];
        }
        moved
    }
}

/// An id as long as authored ones.
fn authored_id(i: usize) -> AuthoredId {
    AuthoredId {
        id: format!("level/props/entity_{i:06}"),
        name: "Prop".into(),
    }
}

/// A place on a 20 by 20 grid of two units around the origin.
fn grid_position(i: usize) -> [f32; 3] {
    let at = |n: usize| (n % 20) as f32 * 0.1 - 1.0;
    [at(i), at(i / 20), 0.0]
}

/// Nothing changed since the previous frame: the walk, the culling and the copies of
/// the drawn half.
#[divan::bench(args = SCENE_SIZES, sample_count = FRAMES, sample_size = 1)]
fn extract_static(bencher: Bencher<'_, '_>, count: usize) {
    let rig = Rig::meshes(count);
    bencher.bench_local(|| rig.runtime.extract_scene_frame().expect("frame"));
    assert_eq!(rig.runtime.extraction_stats().copied, 0, "rebuilt records");
}

/// One mesh in `MOVING_STRIDE` moved since the previous frame.
#[divan::bench(args = SCENE_SIZES, sample_count = FRAMES, sample_size = 1)]
fn extract_moving(bencher: Bencher<'_, '_>, count: usize) {
    let rig = RefCell::new(Rig::meshes(count));
    bencher
        .with_inputs(|| {
            rig.borrow_mut().move_some();
        })
        .bench_local_values(|()| {
            let rig = rig.borrow();
            rig.runtime.extract_scene_frame().expect("frame")
        });
    let mut rig = rig.into_inner();
    let moved = rig.move_some();
    rig.runtime.extract_scene_frame().expect("frame");
    assert_eq!(
        rig.runtime.extraction_stats().copied,
        moved,
        "rebuilt records"
    );
}

/// Every retained mesh record rebuilt, as after a scene change.
#[divan::bench(args = SCENE_SIZES, sample_count = FRAMES, sample_size = 1)]
fn extract_from_scratch(bencher: Bencher<'_, '_>, count: usize) {
    let rig = Rig::meshes(count);
    bencher.bench_local(|| {
        rig.runtime
            .extract_scene_frame_from_scratch()
            .expect("frame")
    });
    let copied = rig.runtime.extraction_stats().copied;
    assert_eq!(copied, count, "rebuilt records");
}

/// A 2D scene: sprite draws are built and sorted anew on every frame.
#[divan::bench(args = SCENE_SIZES, sample_count = FRAMES, sample_size = 1)]
fn extract_sprites(bencher: Bencher<'_, '_>, count: usize) {
    let rig = Rig::sprites(count);
    bencher.bench_local(|| rig.runtime.extract_scene_frame().expect("frame"));
}
