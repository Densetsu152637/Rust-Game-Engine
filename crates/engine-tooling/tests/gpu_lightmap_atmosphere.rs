//! Surfaces under an atmosphere drawn by `GpuRenderer` with their baked light and without it.
//!
//! ```text
//! cargo test -p engine-tooling --test gpu_lightmap_atmosphere -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! The ignored test needs a GPU and fails without one. Each surface stands alone, so nothing shades
//! the sky or reflects light onto it, and the live light of the sky is what the bake has to match.
//! The floor alone would not show a sky that is turned or mirrored: the walls that face the sun and
//! away from it do.
//!
//! The direct light of the sun is live in both images and would hide an error of the sky. It is
//! measured in a third image without ambient light and without the light of the sky, and taken off
//! both. That image has no highlight of the sky either, so what is compared is the diffuse light
//! of the sky plus the same highlight on both sides, a few per cent of it at roughness 1.
#![cfg(feature = "lightmap")]

use anyhow::{Context, Result, ensure};
use engine_core::glam::{Quat, Vec3};
use engine_desktop::render_pipeline::ViewId;
use engine_desktop::{GpuContext, GpuRenderer, OffscreenTarget, RenderLimits, WgpuOptions};
use engine_lightmap::{BakeControl, BakeSettings};
use engine_project::rendering3d::{LightmapMode, SceneRenderFrame};
use engine_project::{Project, Runtime};
use engine_tooling::lightmap::{CollectRequest, PublishOptions, RunRequest, clear, lock, run};
use serde_json::{Value, json};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Edge of the image in pixels. Rows of 16-byte texels must be a multiple of 256 bytes.
const SIZE: u32 = 64;
/// The largest relative difference of a colour channel.
const TARGET: f64 = 0.06;
/// The lights are 12 lux, so 3 in the units of the picture.
const EXPOSURE: f32 = 0.25;
const LUX: f32 = 12.0;
const DISTANCE: f32 = 2.5;

/// A square of 4 x 4 m that faces along `normal`.
struct Surface {
    name: &'static str,
    centre: Vec3,
    normal: Vec3,
}

/// Writes a project with `surface`, a camera in front of it and a sun toward +X, 25 degrees up.
fn write(root: &Path, surface: &Surface) -> Result<()> {
    let vertex =
        |x: f32, y: f32| json!({"position": [x, y, 0], "uv": [0, 0], "color": [1, 1, 1, 1]});
    let mesh = json!({
        "vertices": [vertex(-2.0, -2.0), vertex(2.0, -2.0), vertex(2.0, 2.0), vertex(-2.0, 2.0)],
        "normals": vec![[0, 0, 1]; 4], "uv2": [[0, 1], [1, 1], [1, 0], [0, 0]],
        "indices": [0, 1, 2, 0, 2, 3]});
    let entity =
        |id: &str, components: Value| json!({"id": id, "name": id, "components": components});
    let facing = Quat::from_rotation_arc(Vec3::Z, surface.normal).to_array();
    let elevation = 25.0_f32.to_radians();
    let sun = Vec3::new(elevation.cos(), elevation.sin(), 0.0);
    let scene = json!({"schema": 1, "scene_id": "open", "entities": [
        // A camera looks along its -Z axis, so it is turned like the surface that it looks at.
        entity("camera", json!({
            "Transform": {"position": (surface.centre + surface.normal * DISTANCE).to_array(),
                "rotation": facing},
            "Camera2D": {"logicalSize": [SIZE, SIZE]},
            "Camera3D": {
                "projection": {"kind": "perspective", "fov_y_radians": 0.7, "near": 0.05,
                    "far": 50},
                "lighting": {"exposure": EXPOSURE, "ambient": 0}, "atmosphere": {}}})),
        entity("sun", json!({
            "Transform": {"position": [0, 0, 0],
                "rotation": Quat::from_rotation_arc(Vec3::Z, sun).to_array()},
            "DirectionalLight": {"lux": LUX}, "LightmapStatic": {}})),
        entity("surface", json!({
            "Transform": {"position": surface.centre.to_array(), "rotation": facing},
            "MeshRenderer": {"mesh": "square"},
            "MeshMaterial": {"tint": [0.75, 0.75, 0.75, 1], "metallic": 0, "roughness": 1},
            "LightmapStatic": {}})),
    ]});
    let manifest = json!({"schema": 1, "name": "open", "startup_scene": "scene.json",
        "assets": [{"id": "square", "kind": "mesh", "path": "square.json"}]});
    for (file, value) in [
        ("square.json", mesh),
        ("scene.json", scene),
        ("project.json", manifest),
    ] {
        std::fs::write(root.join(file), value.to_string()).context(file)?;
    }
    Ok(())
}

fn extract(manifest: &Path) -> Result<SceneRenderFrame> {
    let mut runtime = Runtime::new(Project::load(manifest)?)?;
    runtime.start()?;
    Ok(runtime.extract_scene_frame()?)
}

/// The mean linear colour of the middle quarter of the image.
fn middle(
    renderer: &mut GpuRenderer,
    target: &OffscreenTarget,
    frame: &SceneRenderFrame,
) -> Result<[f64; 3]> {
    renderer.render_scene(frame, &target.view, None)?;
    let image = renderer.pipeline()?.read_scene_hdr(ViewId::MAIN)?;
    ensure!(image.size == [SIZE; 2], "{:?} pixels", image.size);
    let inside = SIZE / 4..SIZE * 3 / 4;
    let mut mean = [0.0; 3];
    for y in inside.clone() {
        for x in inside.clone() {
            for (mean, value) in mean.iter_mut().zip(image.pixel(x, y)) {
                *mean += f64::from(value) / f64::from(SIZE * SIZE / 4);
            }
        }
    }
    Ok(mean)
}

#[test]
#[ignore = "needs a GPU"]
fn baked_surfaces_get_the_light_that_the_live_sky_gives_them() -> Result<()> {
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    let adapter = gpu.adapter.get_info();
    println!("MEASURED adapter: {} ({:?})", adapter.name, adapter.backend);
    let target = OffscreenTarget::new(&gpu, SIZE, SIZE)?;
    let mut renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
    let surface = |name, centre, normal| Surface {
        name,
        centre,
        normal,
    };
    let mut means = Vec::new();
    for surface in [
        surface("open floor", Vec3::ZERO, Vec3::Y),
        surface("wall toward the sun", Vec3::Y * 3.0, Vec3::X),
        surface("wall away from the sun", Vec3::Y * 3.0, Vec3::NEG_X),
    ] {
        let name = surface.name;
        let directory = tempfile::tempdir()?;
        write(directory.path(), &surface)?;
        let manifest = directory.path().join("project.json");
        let live = extract(&manifest)?;
        ensure!(live.meshes.iter().all(|draw| draw.lightmap.is_none()));

        let request = RunRequest {
            collect: CollectRequest {
                settings: BakeSettings {
                    texels_per_metre: 2.0,
                    samples: 4096,
                    bounces: 1,
                    ..BakeSettings::default()
                },
                ..CollectRequest::default()
            },
            ..RunRequest::default()
        };
        let threads =
            std::thread::available_parallelism()?.min(NonZeroUsize::MIN.saturating_add(255));
        let control = BakeControl {
            threads,
            cancel: &AtomicBool::new(false),
            progress: &|_| {},
        };
        ensure!(run(&manifest, &request, &control)?.baked);
        let baked = extract(&manifest)?;
        let [draw] = baked.meshes.as_slice() else {
            anyhow::bail!("{name}: {} meshes are drawn", baked.meshes.len());
        };
        let mode = draw.lightmap.as_ref().map(|binding| binding.mode);
        ensure!(mode == Some(LightmapMode::Replace), "{name}: {mode:?}");

        let mut direct = live.clone();
        let camera = direct.camera3d.as_mut().context("no camera")?;
        let features = &mut camera.camera.render_features;
        features.insert("engine.atmosphere.lighting".to_owned(), false);

        let direct = middle(&mut renderer, &target, &direct)?;
        let live = middle(&mut renderer, &target, &live)?;
        let baked = middle(&mut renderer, &target, &baked)?;
        let mut sky = [0.0; 3];
        for channel in 0..3 {
            let expected = live[channel] - direct[channel];
            let found = baked[channel] - direct[channel];
            let error = (found - expected) / expected;
            println!(
                "MEASURED {name}, channel {channel}: live {expected:.6}, baked {found:.6}, \
                 {:+.2}%, direct {:.6}",
                error * 100.0,
                direct[channel]
            );
            ensure!(expected > 0.001, "{name}: the sky gives no light");
            ensure!(error.abs() <= TARGET, "{name}: {:.1}% off", error * 100.0);
            sky[channel] = expected;
        }
        means.push(sky);
    }
    // The walls would not find a turned sky if both sides of it were equally bright.
    let [_, toward, away] = means.as_slice() else {
        anyhow::bail!("three surfaces");
    };
    ensure!(
        toward[0] > away[0] * (1.0 + 1.5 * TARGET),
        "{toward:?} is not brighter than {away:?}"
    );
    Ok(())
}

/// One matte floor under a single overhead light, with zero ambient or sky.
fn direct_floor(root: &Path) -> Result<()> {
    let surface = Surface {
        name: "rough floor",
        centre: Vec3::ZERO,
        normal: Vec3::Y,
    };
    write(root, &surface)?;
    let path = root.join("scene.json");
    let mut scene: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    scene["entities"][0]["components"]["Camera3D"]["atmosphere"] = Value::Null;
    let sun = &mut scene["entities"][1]["components"];
    sun["Transform"]["rotation"] = json!(Quat::from_rotation_arc(Vec3::Z, Vec3::Y).to_array());
    sun["LightmapStatic"]["bake"] = json!("all");
    std::fs::write(path, scene.to_string())?;
    Ok(())
}

fn bake_floor(manifest: &Path) -> Result<bool> {
    let request = RunRequest {
        collect: CollectRequest {
            settings: BakeSettings {
                texels_per_metre: 2.0,
                samples: 16,
                bounces: 1,
                ..BakeSettings::default()
            },
            ..CollectRequest::default()
        },
        ..RunRequest::default()
    };
    let control = BakeControl {
        threads: NonZeroUsize::MIN,
        cancel: &AtomicBool::new(false),
        progress: &|_| {},
    };
    Ok(run(manifest, &request, &control)?.baked)
}

#[test]
fn published_light_leaves_the_frame_until_clear() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    direct_floor(root)?;
    let manifest = root.join("project.json");
    ensure!(extract(&manifest)?.lights.len() == 1);
    ensure!(bake_floor(&manifest)?);
    ensure!(extract(&manifest)?.lights.is_empty());
    ensure!(!bake_floor(&manifest)?);

    // Maps alone never suppress a light. The missing publication must invalidate the cache.
    let path = root.join("scene.json");
    let mut scene: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    scene["baked_lights"]["asset"] = json!("other-lightmaps");
    std::fs::write(&path, scene.to_string())?;
    let mismatched = extract(&manifest)?;
    ensure!(mismatched.indirect.is_some() && mismatched.lights.len() == 1);

    let fields = scene.as_object_mut().context("scene")?;
    ensure!(fields.remove("baked_lights").is_some());
    std::fs::write(&path, scene.to_string())?;
    ensure!(extract(&manifest)?.lights.len() == 1);
    ensure!(bake_floor(&manifest)?);
    ensure!(extract(&manifest)?.lights.is_empty());

    // Another component on the same entity was never baked.
    let mut scene: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    scene["entities"][1]["components"]["PointLight"] = json!({});
    std::fs::write(&path, scene.to_string())?;
    ensure!(extract(&manifest)?.lights.len() == 1);
    clear(&lock(root)?, &manifest, None, PublishOptions::default())?;
    let cleared = extract(&manifest)?;
    ensure!(cleared.lights.len() == 2 && cleared.indirect.is_none());
    let scene: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    ensure!(scene.get("baked_lights").is_none());
    ensure!(scene["entities"][1]["components"]["LightmapStatic"]["bake"] == "all");
    Ok(())
}

#[test]
#[ignore = "needs a GPU"]
fn rough_floor_matches_live_direct_light() -> Result<()> {
    let directory = tempfile::tempdir()?;
    direct_floor(directory.path())?;
    let manifest = directory.path().join("project.json");
    let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
    let target = OffscreenTarget::new(&gpu, SIZE, SIZE)?;
    let mut renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
    let live = middle(&mut renderer, &target, &extract(&manifest)?)?;
    ensure!(bake_floor(&manifest)?);
    let baked = middle(&mut renderer, &target, &extract(&manifest)?)?;
    for (actual, expected) in baked.into_iter().zip(live) {
        ensure!(expected > 0.001, "unlit reference");
        let error = (actual / expected - 1.0).abs();
        println!("MEASURED direct light: live {expected}, baked {actual}, error {error}");
        ensure!(error <= 0.05, "direct light differs by more than 5%");
    }
    Ok(())
}
