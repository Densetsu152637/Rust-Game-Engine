//! Deterministic camera and rigid swarm shared with the allocation benchmark.

use bevy_ecs::entity::Entity;
use engine_project::rendering3d::{MeshMaterial, SceneRenderFrame};
use engine_project::{ActionFrame, AuthoredId, MeshRenderer, Project, Runtime, Transform};
use engine_replay::Variant;
use serde_json::json;
use std::fs;

pub(super) const SEED: u64 = 7189;

pub(super) struct Swarm {
    pub(super) runtime: Runtime,
    pub(super) agents: Vec<Entity>,
    variant: Variant,
    _dir: tempfile::TempDir,
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture directory");
    let scene = json!({"schema":1, "scene_id":"scene", "entities":[
        {"id":"camera", "name":"Camera", "components":{
            "Transform":{"position":[0,0,6]}, "Camera3D":{}}},
        {"id":"sun", "name":"Sun", "components":{"DirectionalLight":{}}}
    ]});
    let manifest = json!({"schema":1, "name":"swarm", "startup_scene":"scene.json",
        "assets":[{"id":"agent", "kind":"mesh", "path":"agent.cgmesh"}]});
    fs::write(dir.path().join("scene.json"), scene.to_string()).expect("scene");
    fs::write(dir.path().join("project.json"), manifest.to_string()).expect("manifest");
    fs::write(
        dir.path().join("agent.cgmesh"),
        "CGMESH 1\nvertex -1 -1 0 0 0\nvertex 1 -1 0 1 0\nvertex 0 1 0 0 1\n",
    )
    .expect("mesh");
    dir
}

impl Swarm {
    pub(super) fn new(count: usize, variant: Variant) -> Self {
        let dir = project();
        let loaded = Project::load(dir.path().join("project.json")).expect("load");
        let mut runtime = Runtime::new(loaded).expect("runtime");
        runtime.start().expect("start");
        runtime.set_rigid_extraction(variant == Variant::Candidate);
        let mut agents = Vec::with_capacity(count);
        let world = runtime.app_mut().world_mut();
        for i in 0..count {
            let n = (i as u64 * 48271 + SEED) % 65521;
            let x = if i.is_multiple_of(3) {
                9000.0
            } else {
                (n % 256) as f32 / 64.0 - 2.0
            };
            let entity = world.spawn((
                AuthoredId {
                    id: format!("agent-{i}"),
                    name: "Agent".into(),
                },
                Transform {
                    position: [x, (n / 256) as f32 / 64.0 - 2.0, 0.0],
                    scale: [0.02; 3],
                    ..Transform::default()
                },
                MeshRenderer {
                    version: 1,
                    mesh: "agent".into(),
                    texture: None,
                },
                MeshMaterial {
                    tint: [(i % 8) as f32 / 8.0, 1.0, 1.0, 1.0],
                    transparent: i.is_multiple_of(5),
                    cast_shadows: false,
                    ..MeshMaterial::default()
                },
            ));
            agents.push(entity.id());
        }
        let dt = 1.0 / 60.0;
        runtime.tick(dt, ActionFrame::default()).expect("tick");
        runtime.extract_scene_frame().expect("prime");
        Self {
            runtime,
            agents,
            variant,
            _dir: dir,
        }
    }

    pub(super) fn advance(&mut self, stride: usize) {
        let world = self.runtime.app_mut().world_mut();
        for &entity in self.agents.iter().step_by(stride) {
            let mut tr = world.get_mut::<Transform>(entity).expect("agent");
            tr.position[2] = 0.05 - tr.position[2];
            if entity == self.agents[0] {
                tr.position[0] = 9000.0 - tr.position[0];
            }
        }
    }

    pub(super) fn extract(&self) -> SceneRenderFrame {
        match self.variant {
            Variant::Baseline => self.runtime.extract_scene_frame_from_scratch(),
            Variant::Candidate => self.runtime.extract_scene_frame(),
        }
        .expect("extraction")
    }
}
