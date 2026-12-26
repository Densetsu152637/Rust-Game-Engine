//! Full-size offscreen silhouette and shadow submission checks.

#[path = "../../engine-project-sim/examples/opt_boss_lod/creature.rs"]
mod creature;

use anyhow::{Result, ensure};
use bevy_ecs::prelude::*;
use engine_desktop::{OffscreenSprites, RenderLimits, WgpuBackends};
use engine_project::{
    Camera2D, GeometryOverride, RenderFrame,
    content::Mesh,
    lights::{DirectionalLight, LightInstance3D},
    rendering3d::*,
    simulation::{
        PhysicsBody3D,
        region_lod::{Counts, Level, Region, RegionSkin},
    },
};
use engine_replay::Conditions;
use glam::{Mat4, Vec3};
use serde_json::json;
use std::sync::Arc;

const SIDE: u32 = 384;

fn scene(eye: Vec3) -> Result<SceneRenderFrame> {
    let mut sun = DirectionalLight::default();
    sun.shadows.enabled = true;
    sun.shadows.cascades = 1;
    sun.shadows.resolution = 512;
    let camera = Camera3D {
        projection: Projection3D::Perspective {
            fov_y_radians: std::f32::consts::FRAC_PI_2,
            near: 0.1,
            far: 100.,
        },
        ..Default::default()
    };
    let world = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y).inverse();
    let light = LightInstance3D::directional_toward("sun", [1., 2., 1.], sun)?;
    Ok(SceneRenderFrame {
        indirect: None,
        applied_origin: [0.; 3],
        scene_time: 0.,
        mesh_options: Default::default(),
        mesh_motion: Default::default(),
        sprites: RenderFrame {
            camera: Camera2D {
                logical_size: [SIDE, SIDE],
                ..Default::default()
            },
            draws: vec![],
        },
        camera3d: Some(CameraInstance3D {
            camera,
            world: world.to_cols_array_2d(),
        }),
        meshes: vec![],
        lights: vec![light],
        post: Default::default(),
        ray_tracing: None,
        materials2d: Default::default(),
        lighting2d: None,
        fog_volumes: vec![],
        streams: vec![],
    })
}

fn draw(mesh: Arc<Mesh>) -> MeshDraw3D {
    MeshDraw3D {
        lightmap: None,
        id: "dragon".into(),
        mesh,
        texture: None,
        metallic_roughness_texture: None,
        normal_texture: None,
        model: Mat4::IDENTITY.to_cols_array_2d(),
        material: MeshMaterial {
            unlit: true,
            cast_shadows: false,
            ..Default::default()
        },
        shader: None,
    }
}

struct Capture {
    mask: Vec<bool>,
    draws: usize,
    triangles: usize,
}

fn capture(
    renderer: &mut OffscreenSprites,
    scene: &mut SceneRenderFrame,
    mesh: Arc<Mesh>,
    background: &[u8],
) -> Result<Capture> {
    let triangles = mesh.indices.len() / 3;
    scene.meshes.clear();
    scene.meshes.push(draw(mesh));
    // Only the caster bit changes. The difference isolates the actual atlas
    // draw calls for this one indexed mesh without assuming one per cascade.
    let control = renderer.render_scene(scene)?;
    scene.meshes[0].material.cast_shadows = true;
    let shadowed = renderer.render_scene(scene)?;
    let pixels = renderer.read_rgba()?;
    ensure!(shadowed.batches > control.batches, "missing shadow draw");
    let draws = shadowed.batches - control.batches;
    let mask = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(background.as_chunks::<4>().0)
        .map(|(pixel, clear)| pixel != clear)
        .collect();
    Ok(Capture {
        mask,
        draws,
        triangles: triangles * draws,
    })
}

struct Actor {
    world: World,
    owner: Entity,
    skin: RegionSkin,
}

impl Actor {
    fn new() -> Result<Self> {
        let mut world = World::new();
        let owner = world.spawn(PhysicsBody3D::default()).id();
        let skin = RegionSkin::new(owner, creature::regions(true))?;
        Ok(Self { world, owner, skin })
    }

    fn pose(&mut self, frame: usize, eye: Option<Vec3>) -> Result<(Arc<Mesh>, Counts)> {
        let palette = creature::pose(frame);
        let counts = self.skin.publish(&mut self.world, &palette, eye)?;
        let mesh = self.world.get::<GeometryOverride>(self.owner).unwrap();
        Ok((mesh.0.clone(), counts))
    }
}

fn main() -> Result<()> {
    let mut renderer =
        OffscreenSprites::wgpu(WgpuBackends::Primary, SIDE, SIDE, RenderLimits::default())?;
    let mut conditions = Conditions::new(
        "full sea dragon silhouette and shadow draws",
        creature::SEED,
        [SIDE; 2],
        "approach, orbit, retreat",
    );
    conditions.device = Some(renderer.backend_description());
    let mut source = Actor::new()?;
    let mut adaptive = Actor::new()?;
    let mut frames = Vec::new();
    let mut switches = 0;
    for frame in 0..=40 {
        let eye = creature::eye(frame);
        let mut scene = scene(eye)?;
        renderer.render_scene(&scene)?;
        let background = renderer.read_rgba()?;
        let (mesh, reference) = source.pose(frame, None)?;
        ensure!(reference.shadow_triangles >= 2_000_000);
        let fixed = capture(&mut renderer, &mut scene, mesh, &background)?;
        let (mesh, selected) = adaptive.pose(frame, Some(eye))?;
        let candidate = capture(&mut renderer, &mut scene, mesh, &background)?;
        ensure!(fixed.draws == candidate.draws);
        ensure!(candidate.triangles < fixed.triangles);
        let pairs = fixed.mask.iter().zip(&candidate.mask);
        let intersection = pairs.clone().filter(|(a, b)| **a && **b).count();
        let union = pairs.filter(|(a, b)| **a || **b).count();
        ensure!(intersection > 0, "empty silhouette at frame {frame}");
        let iou = intersection as f64 / union as f64;
        ensure!(iou >= 0.90, "silhouette IoU {iou} at frame {frame}");
        switches += selected.transitions;
        frames.push(json!({
            "frame": frame,
            "selected": selected,
            "intersection_pixels": intersection,
            "union_pixels": union,
            "iou": iou,
            "source_shadow_draws": fixed.draws,
            "source_shadow_triangles": fixed.triangles,
            "adaptive_shadow_draws": candidate.draws,
            "adaptive_shadow_triangles": candidate.triangles,
        }));
    }
    ensure!(switches > 0);
    println!("{}", json!({"conditions": conditions, "frames": frames}));
    Ok(())
}
