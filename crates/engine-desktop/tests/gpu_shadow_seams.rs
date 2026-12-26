//! An authored room of planes without thickness under a shadowed sun: project JSON ->
//! runtime extraction -> desktop GPU HDR readback with the built-in lit material.
//! Run explicitly on a real adapter with --ignored --test-threads=1.
use anyhow::Result;
use engine_desktop::*;
use engine_project::{Project, Runtime};
use glam::{Mat4, Vec2, Vec3};
use serde_json::{Value, json};
use std::f32::consts::PI;
use std::fs;

/// The camera in the room.
const EYE: [f32; 3] = [1.5, 1.6, 2.6];

/// Rotation of `angle` radians around x (0), y (1) or z (2).
fn turn(axis: usize, angle: f32) -> [f32; 4] {
    let mut rotation = [0.0, 0.0, 0.0, (angle * 0.5).cos()];
    rotation[axis] = (angle * 0.5).sin();
    rotation
}

fn wall(id: &str, position: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> Value {
    json!({"id": id, "name": id, "components": {
        "Transform": {"position": position, "rotation": rotation, "scale": scale},
        "MeshRenderer": {"mesh": "quad"},
        "MeshMaterial": {"tint": [0.8, 0.8, 0.8, 1], "roughness": 1, "metallic": 0}
    }})
}

/// The HDR image of a room of 4 x 3 x 6 metres; `gap` metres are missing from the wall
/// toward the sun, which lights with `lux`. With `bumps`, every wall has a normal map.
fn image(lux: f32, gap: f32, bumps: bool) -> Result<render_pipeline::HdrImage> {
    let quarter = PI * 0.5;
    let west = 6.0 - gap;
    let mut entities = json!([
        {"id": "camera", "name": "camera", "components": {
            "Transform": {"position": EYE, "rotation": turn(1, 0.45)},
            "Camera3D": {
                "projection": {"kind": "perspective", "fov_y_radians": 1.1, "near": 0.1, "far": 100},
                "lighting": {"ambient": 0.12, "exposure": 0.01}
            }
        }},
        {"id": "sun", "name": "sun", "components": {
            "Transform": {"position": [0, 5, 0], "rotation": sun_rotation()},
            "DirectionalLight": {"lux": lux, "shadows": {"enabled": true}}
        }},
        wall("floor", [0.0, 0.0, 0.0], turn(0, 0.0), [4.0, 1.0, 6.0]),
        wall("ceiling", [0.0, 3.0, 0.0], turn(0, PI), [4.0, 1.0, 6.0]),
        wall("back", [0.0, 1.5, -3.0], turn(0, quarter), [4.0, 1.0, 3.0]),
        wall("front", [0.0, 1.5, 3.0], turn(0, -quarter), [4.0, 1.0, 3.0]),
        wall("east", [2.0, 1.5, 0.0], turn(2, quarter), [3.0, 1.0, 6.0]),
        wall("west", [-2.0, 1.5, -gap * 0.5], turn(2, -quarter), [3.0, 1.0, west]),
    ]);
    if bumps {
        for entity in entities.as_array_mut().into_iter().flatten() {
            if let Some(material) = entity["components"].get_mut("MeshMaterial") {
                material["normal_texture"] = json!("bumps");
            }
        }
    }
    let vertices = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]].map(
        |[x, z]| json!({"position": [x, 0.0, z], "uv": [x + 0.5, z + 0.5], "color": [1, 1, 1, 1]}),
    );
    let quad = json!({
        "vertices": vertices,
        "normals": [[0, 1, 0], [0, 1, 0], [0, 1, 0], [0, 1, 0]],
        "indices": [0, 2, 1, 0, 3, 2]
    });
    let project = json!({
        "schema": 1, "name": "room", "startup_scene": "scene.json",
        "assets": [
            {"id": "quad", "kind": "mesh", "path": "quad.json"},
            {"id": "bumps", "kind": "texture", "path": "bumps.ppm"}
        ]
    });
    let scene = json!({"schema": 1, "scene_id": "room", "entities": entities});
    let dir = tempfile::tempdir()?;
    for (name, value) in [
        ("project.json", project),
        ("scene.json", scene),
        ("quad.json", quad),
    ] {
        fs::write(dir.path().join(name), value.to_string())?;
    }
    fs::write(dir.path().join("bumps.ppm"), bumps_ppm())?;
    let mut runtime = Runtime::new(Project::load(dir.path().join("project.json"))?)?;
    runtime.start()?;
    let frame = runtime.extract_scene_frame()?;
    let gpu = render_pipeline::GpuContext::headless_with_options(&WgpuOptions::default())?;
    let target = OffscreenTarget::new(&gpu, 960, 540)?;
    let mut renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
    renderer.render_scene(&frame, &target.view, None)?;
    Ok(renderer
        .pipeline()?
        .read_scene_hdr(render_pipeline::ViewId::MAIN)?)
}

/// A normal map of 16 x 16 patches that tilt 10 degrees to eight sides in turn.
fn bumps_ppm() -> String {
    let (tilt, up) = f32::to_radians(10.0).sin_cos();
    let texels = (0..256).map(|i| {
        let (sin, cos) = ((i * 5 + i / 16) as f32 * PI * 0.25).sin_cos();
        let [r, g, b] = [cos * tilt, sin * tilt, up].map(|v| (v * 127.5 + 127.5).round());
        format!("{r} {g} {b}\n")
    });
    format!("P3\n16 16\n255\n{}", texels.collect::<String>())
}

/// Turned 1.25 radians to the right of -z, then 0.75 down.
fn sun_rotation() -> [f32; 4] {
    let ([_, y, _, yw], [x, _, _, xw]) = (turn(1, -1.25), turn(0, -0.75));
    [yw * x, y * xw, -y * x, yw * xw]
}

#[test]
#[ignore = "requires a GPU adapter"]
fn the_sun_does_not_enter_a_closed_room_along_its_seams() -> Result<()> {
    closed_room(false)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn the_sun_does_not_enter_a_closed_room_with_normal_mapped_walls() -> Result<()> {
    closed_room(true)
}

fn closed_room(bumps: bool) -> Result<()> {
    let night = image(0.0, 0.0, bumps)?;
    let day = image(300.0, 0.0, bumps)?;
    let open = image(300.0, 2.0, bumps)?;
    let brighter = |image: &render_pipeline::HdrImage| -> Vec<Vec2> {
        (0..image.pixels.len() as u32)
            .map(|index| (index % image.size[0], index / image.size[0]))
            .filter(|&(x, y)| image.pixel(x, y)[0] > night.pixel(x, y)[0] + 1e-3)
            .map(|(x, y)| Vec2::new(x as f32 + 0.5, y as f32 + 0.5))
            .collect()
    };
    // The outer corners, a texel or two of the shadow map wide, are a limit of the map
    // (docs/rendering-lights.md).
    let camera = Mat4::from_rotation_y(-0.45) * Mat4::from_translation(-Vec3::from(EYE));
    let clip = glam::camera::rh::proj::directx::perspective(1.1, 16.0 / 9.0, 0.1, 100.0) * camera;
    let corners = [-2.0, 2.0].map(|x| {
        [0.0, 3.0].map(|y| {
            let corner = clip.project_point3(Vec3::new(x, y, -3.0));
            Vec2::new(corner.x + 1.0, 1.0 - corner.y) * Vec2::new(480.0, 270.0)
        })
    });
    let at_corner = |pixel: &Vec2| corners.iter().flatten().any(|c| c.distance(*pixel) < 3.0);
    let (closed, open) = (brighter(&day), brighter(&open));
    let (at_corners, seams): (Vec<_>, Vec<_>) = closed.into_iter().partition(at_corner);
    println!(
        "normal maps {bumps}: the sun lights {} pixels along seams, {} at corners; with a gap in the \
         wall {}",
        seams.len(),
        at_corners.len(),
        open.len()
    );
    assert!(open.len() > 5_000, "the sun reaches the room");
    assert!(seams.is_empty(), "{seams:?}");
    assert!(at_corners.len() <= 2, "{at_corners:?}");
    Ok(())
}
