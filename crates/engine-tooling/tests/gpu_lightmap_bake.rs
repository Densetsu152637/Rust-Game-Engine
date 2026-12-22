//! Baked scenes drawn by `GpuRenderer` against the reference path tracer of `engine-render-rt`
//! (`docs/decisions/lightmap-baker.md`, Decision 8).
//!
//! ```text
//! cargo test -p engine-tooling --test gpu_lightmap_bake -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! The ignored tests need a Vulkan adapter with ray queries. Without one they **fail** and say
//! why; they never pass without a comparison. Every figure that they measure is on a line that
//! starts with `MEASURED`; the figures belong in `docs/rendering-lightmaps.md`, "Accuracy".
//!
//! # Why both images must be equal
//!
//! Paths are relative to `crates/`, and a file is named in full once: `bake.rs` and `bake/` are in
//! `engine-lightmap/src`, `path_trace.wgsl` in `engine-render-rt/src/shaders`, `material.wgsl`,
//! `lit.wgsl`, `indirect/` and `pipeline/` in `engine-render-pipeline/src`. `T(x)` is irradiance /
//! pi at the surface point `x`, `a` the base colour, `n` the setting `bounces`.
//!
//! **Baked image.** A texel holds `T(x) = 1/pi * integral of L(x, w) cos dw`
//! (`engine-lightmap/src/bake.rs:5-17`). The bake estimates it as the plain mean of the radiance
//! along cosine-weighted rays, so no pi is left (`bake.rs:41-45`, `bake/path.rs:50-68`). A path
//! has the rays `reflections = 0..=n`; each collects sky or emission where it ends, and each hit
//! before the last multiplies the path with `a` (`bake/path.rs:82-111`). So the texel holds the
//! light after 0 to `n` reflections. The renderer draws `a * (1 - metallic) * T * (1 - F)`
//! (`engine-render-pipeline/src/indirect/material.wgsl:69-71`).
//!
//! **Reference image.** The camera ray is number 0 of the loop `0..=max_bounces`
//! (`engine-render-rt/src/shaders/path_trace.wgsl:43`). Each hit adds its emission and multiplies
//! the path with `a`, because the sampling density is `cos / pi` (`path_trace.wgsl:51`, `:60`;
//! `shading.wgsl:47-55`). At the first hit this gives `a * T`, where the rays after the camera ray
//! are the numbers `1..=max_bounces`. The bake has `n + 1` such rays, so the images hold the same
//! light for **`max_bounces = n + 1`**. Russian roulette starts at `bounce + 1 >= rr_start`
//! (`path_trace.wgsl:61`); the largest `bounce + 1` is `n + 1`, so `rr_start = n + 2` never runs it.
//!
//! **The factor 0.96.** At roughness 1, `F = F0 + (max(1 - 1, F0) - F0) * (..)^5 = F0`, and
//! `F0 = 0.04` for metallic 0 (`material.wgsl:54-55`), at every angle. The reference has no
//! Fresnel term. The test divides lit pixels of the baked image by `1 - 0.04`; an unlit pixel shows
//! its colour as it is (`engine-render-pipeline/src/wgsl/lit.wgsl:75`) and is not divided.
//!
//! **Units and exposure.** Both images are linear RGB radiance with the exposure applied. Only
//! lights are multiplied by the exposure of the camera
//! (`engine-desktop/src/renderer/scene3d.rs:237`), and these scenes have none. The ambient light
//! and the colour of an unlit mesh are exposed as authored: the renderer reads them unscaled
//! (`scene3d.rs:90`, `lit.wgsl:27`, `:75`) and so does the bake
//! (`engine-tooling/src/lightmap/collect/camera.rs:151-168`, `collect/material.rs`). The path
//! tracer has no exposure at all, so it gets the same numbers as `emissive` and as sky radiance.
//! The cameras have the exposure [`EXPOSURE`]: if any step applied it to these terms, the images
//! would differ by that factor.
//!
//! **What each side leaves out, and why that does not matter here.**
//!
//! | Term | Baked image | Reference | In these scenes |
//! | --- | --- | --- | --- |
//! | Point, spot, area and sun light | live only | cannot | none; the CPU tests of `engine-lightmap` cover them |
//! | Specular of the camera hit | environment only | none | no environment, so the black cube is read (`indirect/scene.rs:143`, `:316`): zero |
//! | Specular and Fresnel of the bounces | none (`bake.rs:66-68`) | none | equal |
//! | Tone mapping, bloom | after the image that is read (`pipeline/readback.rs:133-159`) | none | linear values on both sides |
//! | Screen AO, screen or ray-traced GI, fog | off without a request | none | equal |
//! | Interpolated normals | in the first ray | geometric only | flat meshes: equal |
//! | Anti-aliasing | none | `jitter: false` | both sample pixel centres |
//!
//! **What remains is the error that the target allows**: the noise of both sides; the bilinear
//! filter between texels of 1/8 m; half a texel at the rim of a region, where the filter reads
//! padding that `dilate` filled from the rim (`engine-lightmap/src/dilate.rs:5-12`), or clamps at
//! the border of the map; and `Rgba16Float` in the map and in the image
//! (`indirect/gpu.rs:8`), at most 0.05% per rounding. All receivers are quads that fill their
//! region, so there are no other dilated texels, and no seams inside a mesh.
//!
//! # What the targets can find
//!
//! The scenes were chosen with a separate Monte Carlo model of both images (NumPy, 40 x 40 pixels,
//! same scenes, density and `n`). Its results are **estimates, not measurements of this test**:
//! the mean error of each deliberate fault, against the target of 5%.
//!
//! | Fault | Emitter room | Sky room | Neighbours |
//! | --- | --- | --- | --- |
//! | none (mostly noise of the model) | 2% | 3% | 2% |
//! | the bake lacks a bounce | 12% | 14% | no bounces |
//! | the bake has one too many | 27% | 30% | no bounces |
//! | u flipped | 47% | 37% | 86% |
//! | v flipped | 19% | 23% | 46% |
//! | u and v swapped | 29% | 13% | 34% |
//! | factor pi, factor 1/pi | 214%, 68% | same | same |
//!
//! A bounce term that is counted twice adds the last share again: at least `0.27 / 1.27 = 21%`.
//! The tests do not rely on this table: they make each fault and check that the comparison finds
//! it ([`MISS`]). The targets do **not** find a factor as small as the missing 0.96 itself;
//! `gpu_authored_lightmap` of `engine-desktop` checks that one within about 1%.
#![cfg(feature = "lightmap")]

use anyhow::{Context, Result, ensure};
use engine_core::glam::{EulerRot, Mat4, Quat, Vec3};
use engine_desktop::render_pipeline::ViewId;
use engine_desktop::{
    GpuContext, GpuRenderer, OffscreenTarget, RenderLimits, WgpuOptions, camera_matrix, wgpu,
};
use engine_lightmap::{BakeControl, BakeSettings};
use engine_project::rendering3d::{LightmapMode, MeshLightmap, SceneRenderFrame};
use engine_project::{Project, Runtime};
use engine_render_rt::{
    IDENTITY_TRANSFORM, PathTracer, PathTracerParams, ProbeRay, RayTracingStatus, RayTracingTier,
    RtDevice, RtIndices, RtInstanceDesc, RtMaterial, RtMeshData, RtScene, RtSceneLimits,
    RtUnavailableCause, StandaloneOptions,
};
use engine_tooling::lightmap::{CollectRequest, RunRequest, run};
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Decision 8: the largest mean absolute relative error.
const TARGET_MEAN: f64 = 0.05;
/// Decision 8: a pixel is near when its error is at most this.
const NEAR: f64 = 0.10;
/// Decision 8: the smallest share of near pixels among those that are not on an edge.
const TARGET_NEAR_SHARE: f64 = 0.95;
/// A deliberate fault must have at least this many times the mean error that the target allows.
const MISS: f64 = 1.5;
/// `1 - F` of a dielectric at roughness 1.
const DIFFUSE_WEIGHT: f64 = 0.96;
/// Not 1, so that an exposure on a term that is already exposed shows.
const EXPOSURE: f32 = 0.25;
/// Edge of both images in pixels. Rows of 16-byte texels must be a multiple of 256 bytes.
const SIZE: u32 = 128;
const TEXELS_PER_METRE: f32 = 8.0;
const PADDING: u32 = 2;
/// The bounces of the rooms, and so [`PathTracerParams::max_bounces`] less one.
const ROOM_BOUNCES: u32 = 2;
/// Frames of the path tracer in one submission.
const FRAMES_PER_SUBMIT: u32 = 64;
const GPU_TIMEOUT: Duration = Duration::from_secs(60);

const NEUTRAL: [f32; 3] = [0.75; 3];
const RED: [f32; 3] = [0.75, 0.12, 0.08];
const WARM: [f32; 3] = [1.0, 0.85, 0.6];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Lit, and holds a region of a map.
    Receiver,
    /// Unlit: emits its colour on both faces and reflects nothing.
    Emitter,
    /// Lit, blocks and reflects light, but holds no region.
    Blocker,
}

/// A flat rectangle. It is seen from the front with `down` pointing down, so UV2 grows along
/// `right` and `down`, as the rows and columns of its region do.
struct Quad {
    id: &'static str,
    kind: Kind,
    colour: [f32; 3],
    centre: Vec3,
    /// From the centre to the right edge.
    right: Vec3,
    /// From the centre to the lower edge.
    down: Vec3,
}

impl Quad {
    const fn new(
        id: &'static str,
        kind: Kind,
        colour: [f32; 3],
        [centre, right, down]: [[f32; 3]; 3],
    ) -> Self {
        Self {
            id,
            kind,
            colour,
            centre: Vec3::from_array(centre),
            right: Vec3::from_array(right),
            down: Vec3::from_array(down),
        }
    }

    /// Lower left, lower right, upper right, upper left: counter-clockwise from the front.
    fn corners(&self) -> [Vec3; 4] {
        [
            self.down - self.right,
            self.down + self.right,
            self.right - self.down,
            -self.right - self.down,
        ]
    }

    /// The mesh asset, around the origin.
    fn mesh(&self) -> Value {
        let normal = self.right.cross(-self.down).normalize().to_array();
        let vertices = self.corners().map(
            |corner| json!({"position": corner.to_array(), "uv": [0, 0], "color": [1, 1, 1, 1]}),
        );
        let normals = [normal; 4];
        json!({"vertices": vertices, "normals": normals, "indices": QUAD_INDICES,
            "uv2": [[0, 1], [1, 1], [1, 0], [0, 0]]})
    }

    fn entity(&self) -> Value {
        let [red, green, blue] = self.colour;
        json!({"id": self.id, "name": self.id, "components": {
            "Transform": {"position": self.centre.to_array()},
            "MeshRenderer": {"mesh": format!("mesh-{}", self.id)},
            "MeshMaterial": {"tint": [red, green, blue, 1], "metallic": 0, "roughness": 1,
                "unlit": self.kind == Kind::Emitter},
            "LightmapStatic": {"receive": self.kind == Kind::Receiver}}})
    }
}

const QUAD_INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];

/// A scene, its camera and how well both sides are sampled.
struct Case {
    name: &'static str,
    quads: Vec<Quad>,
    /// Radiance of the sky.
    ambient: f32,
    eye: Vec3,
    /// Turns the camera from -Z towards -X, then up.
    yaw_pitch_degrees: [f32; 2],
    fov_y_degrees: f32,
    bounces: u32,
    /// Paths per texel.
    samples: u32,
    /// Paths per pixel of one reference image; the comparison uses the mean of two.
    frames: u32,
}

/// A room of 4 x 3 x 4 m without its ceiling, with one red wall.
fn walls() -> Vec<Quad> {
    let wall = |id, colour, place| Quad::new(id, Kind::Receiver, colour, place);
    vec![
        wall(
            "floor",
            NEUTRAL,
            [[0.0; 3], [2.0, 0.0, 0.0], [0.0, 0.0, 2.0]],
        ),
        wall(
            "back",
            NEUTRAL,
            [[0.0, 1.5, -2.0], [2.0, 0.0, 0.0], [0.0, -1.5, 0.0]],
        ),
        wall(
            "front",
            NEUTRAL,
            [[0.0, 1.5, 2.0], [-2.0, 0.0, 0.0], [0.0, -1.5, 0.0]],
        ),
        wall(
            "left",
            RED,
            [[-2.0, 1.5, 0.0], [0.0, 0.0, -2.0], [0.0, -1.5, 0.0]],
        ),
        wall(
            "right",
            NEUTRAL,
            [[2.0, 1.5, 0.0], [0.0, 0.0, 2.0], [0.0, -1.5, 0.0]],
        ),
    ]
}

/// A closed room under a black sky, lit by an unlit plate that hangs off the middle.
fn emitter_room() -> Case {
    let mut quads = walls();
    quads.push(Quad::new(
        "ceiling",
        Kind::Receiver,
        NEUTRAL,
        [[0.0, 3.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, -2.0]],
    ));
    quads.push(Quad::new(
        "plate",
        Kind::Emitter,
        WARM,
        [[0.6, 2.2, -0.5], [1.0, 0.0, 0.0], [0.0, 0.0, -0.8]],
    ));
    Case {
        name: "emitter room",
        quads,
        ambient: 0.0,
        eye: Vec3::new(1.3, 1.5, 1.8),
        yaw_pitch_degrees: [35.0, -8.0],
        fov_y_degrees: 75.0,
        bounces: ROOM_BOUNCES,
        samples: 4096,
        frames: 8192,
    }
}

/// The same room, lit only by the sky through a hole of 1.8 x 2 m in a corner of the ceiling.
///
/// The camera looks down by half its field of view, so no ray of it goes up, and it never sees
/// the hole: the background of the renderer is not the sky that lights the scene.
fn sky_room() -> Case {
    let mut quads = walls();
    quads.push(Quad::new(
        "ceiling",
        Kind::Receiver,
        NEUTRAL,
        [[-0.9, 3.0, 0.0], [1.1, 0.0, 0.0], [0.0, 0.0, -2.0]],
    ));
    quads.push(Quad::new(
        "ceiling-corner",
        Kind::Receiver,
        NEUTRAL,
        [[1.1, 3.0, -1.0], [0.9, 0.0, 0.0], [0.0, 0.0, -1.0]],
    ));
    Case {
        name: "sky room",
        quads,
        ambient: 1.0,
        eye: Vec3::new(1.5, 2.3, 1.7),
        yaw_pitch_degrees: [40.0, -35.0],
        fov_y_degrees: 70.0,
        bounces: ROOM_BOUNCES,
        samples: 4096,
        frames: 8192,
    }
}

/// Two panels on the ground whose regions lie side by side in one map. An upright plate beside
/// each lights it from one corner; the plate of `dark` has 2% of the radiance of the other. A
/// black wall keeps the light of the two apart. The camera hangs over the middle.
///
/// Bleeding shows on `dark`: at equal places the other panel is 50 times brighter, so a weight of
/// 0.1% on a texel of `bright` is already an error of 5%.
fn neighbours() -> Case {
    let panel = |id, x| {
        let place = [[x, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        Quad::new(id, Kind::Receiver, NEUTRAL, place)
    };
    let plate = |id, colour, x, z| {
        let place = [[x, 1.35, z], [0.0, 0.0, 0.7], [0.0, -1.25, 0.0]];
        Quad::new(id, Kind::Emitter, colour, place)
    };
    Case {
        name: "neighbours",
        quads: vec![
            panel("bright", -1.2),
            panel("dark", 1.2),
            plate("bright-plate", WARM, -2.3, -0.3),
            plate("dark-plate", WARM.map(|v| v * 0.02), 2.3, 0.3),
            Quad::new(
                "divider",
                Kind::Blocker,
                [0.0; 3],
                [[0.0, 2.0, 0.0], [0.0, 0.0, 4.0], [0.0, -2.0, 0.0]],
            ),
        ],
        ambient: 0.0,
        eye: Vec3::new(0.0, 6.0, 0.0),
        yaw_pitch_degrees: [0.0, -90.0],
        fov_y_degrees: 46.0,
        // The panels lie in one plane and nothing else reflects, so the least setting will do.
        bounces: 1,
        samples: 16384,
        frames: 16384,
    }
}

/// A baked project and what its runtime hands to the renderer.
struct Baked {
    frame: SceneRenderFrame,
    /// The noise that the bake estimated for itself.
    noise: f32,
    _directory: tempfile::TempDir,
}

/// Writes `case` as a project, bakes it as a user does and extracts a frame.
fn bake(case: &Case, samples: u32) -> Result<Baked> {
    let directory = tempfile::tempdir()?;
    let write = |file: &str, value: &Value| {
        std::fs::write(directory.path().join(file), value.to_string()).context(file.to_owned())
    };
    let mut assets = Vec::new();
    let [yaw, pitch] = case.yaw_pitch_degrees.map(f32::to_radians);
    let rotation = Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0);
    let mut entities = vec![json!({"id": "camera", "name": "camera", "components": {
        "Transform": {"position": case.eye.to_array(), "rotation": rotation.to_array()},
        "Camera2D": {"logicalSize": [SIZE, SIZE]},
        "Camera3D": {
            "projection": {"kind": "perspective", "fov_y_radians": case.fov_y_degrees.to_radians(),
                "near": 0.05, "far": 50},
            "lighting": {"ambient": case.ambient, "exposure": EXPOSURE}}}})];
    for quad in &case.quads {
        let file = format!("{}.mesh.json", quad.id);
        write(&file, &quad.mesh())?;
        assets.push(json!({"id": format!("mesh-{}", quad.id), "path": file, "kind": "mesh"}));
        entities.push(quad.entity());
    }
    let scene = json!({"schema": 1, "scene_id": "baked", "entities": entities});
    write("scene.json", &scene)?;
    let manifest = json!({"schema": 1, "name": "baked", "startup_scene": "scene.json",
        "assets": assets});
    write("project.json", &manifest)?;
    let manifest = directory.path().join("project.json");

    let request = RunRequest {
        collect: CollectRequest {
            settings: BakeSettings {
                texels_per_metre: TEXELS_PER_METRE,
                samples,
                bounces: case.bounces,
                padding: PADDING,
                ..BakeSettings::default()
            },
            ..CollectRequest::default()
        },
        ..RunRequest::default()
    };
    let threads = std::thread::available_parallelism()?.min(NonZeroUsize::MIN.saturating_add(255));
    let control = BakeControl {
        threads,
        cancel: &AtomicBool::new(false),
        progress: &|_| {},
    };
    let report = run(&manifest, &request, &control)?;
    let stats = report.stats.context("the project was not baked")?;
    // Either would mean light that the reference does not have.
    ensure!(report.warnings.is_empty(), "{:?}", report.warnings);
    ensure!(stats.filled_texels == 0, "{stats:?}");

    let mut runtime = Runtime::new(Project::load(&manifest)?)?;
    runtime.start()?;
    Ok(Baked {
        frame: runtime.extract_scene_frame()?,
        noise: stats.noise,
        _directory: directory,
    })
}

/// Checks that every receiver in view replaces its indirect diffuse light by its region.
fn check_bindings(case: &Case, frame: &SceneRenderFrame) -> Result<()> {
    for draw in &frame.meshes {
        let quad = case.quads.iter().find(|quad| quad.id == draw.id);
        let quad = quad.with_context(|| format!("unknown draw {}", draw.id))?;
        let bound = draw.lightmap.as_ref().map(|binding| binding.mode);
        let expected = (quad.kind == Kind::Receiver).then_some(LightmapMode::Replace);
        ensure!(bound == expected, "{}: {bound:?}", draw.id);
    }
    Ok(())
}

/// Checks that only the padding of both lies between the regions of the two panels.
fn check_adjacent(frame: &SceneRenderFrame) -> Result<()> {
    let binding = |id: &str| -> Result<&MeshLightmap> {
        let draw = frame.meshes.iter().find(|draw| draw.id == id);
        let binding = draw.and_then(|draw| draw.lightmap.as_ref());
        binding.with_context(|| format!("{id} has no region"))
    };
    let (bright, dark) = (binding("bright")?, binding("dark")?);
    ensure!(
        bright.lightmap == dark.lightmap,
        "the panels are in two maps"
    );
    let maps = &frame
        .indirect
        .as_ref()
        .context("no indirect asset")?
        .lightmaps;
    let width = maps[bright.lightmap].size[0] as f32;
    let gap = (dark.offset[0] - bright.offset[0] - bright.scale[0]) * width;
    ensure!(
        (gap - 2.0 * PADDING as f32).abs() < 0.01 && bright.offset[1] == dark.offset[1],
        "the regions are not side by side: {bright:?}, {dark:?}"
    );
    Ok(())
}

/// Draws frames with the renderer of the desktop host.
struct Raster {
    renderer: GpuRenderer,
    target: OffscreenTarget,
}

impl Raster {
    fn open() -> Result<Self> {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())?;
        let adapter = gpu.adapter.get_info();
        println!(
            "MEASURED renderer adapter: {} ({:?})",
            adapter.name, adapter.backend
        );
        let target = OffscreenTarget::new(&gpu, SIZE, SIZE)?;
        let renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
        Ok(Self { renderer, target })
    }

    /// The linear scene colour before tone mapping, top row first, without the Fresnel weight of
    /// the lit pixels. `quads` names the quad in every pixel.
    fn draw(
        &mut self,
        case: &Case,
        quads: &[Option<usize>],
        frame: &SceneRenderFrame,
    ) -> Result<Vec<[f64; 3]>> {
        self.renderer.render_scene(frame, &self.target.view, None)?;
        let image = self.renderer.pipeline()?.read_scene_hdr(ViewId::MAIN)?;
        ensure!(
            image.size == [SIZE; 2],
            "the image has {:?} pixels",
            image.size
        );
        let pixels = image.pixels.iter().zip(quads);
        Ok(pixels
            .map(|(&[red, green, blue, _], quad)| {
                let lit = quad.is_some_and(|quad| case.quads[quad].kind != Kind::Emitter);
                let weight = if lit { DIFFUSE_WEIGHT } else { 1.0 };
                [red, green, blue].map(|value| f64::from(value) / weight)
            })
            .collect())
    }
}

/// `frame` with other UV2 coordinates on every mesh that has a region.
fn with_uv2(frame: &SceneRenderFrame, change: fn([f32; 2]) -> [f32; 2]) -> SceneRenderFrame {
    let mut changed = frame.clone();
    for draw in changed.meshes.iter_mut().filter(|d| d.lightmap.is_some()) {
        let mut mesh = (*draw.mesh).clone();
        for uv in &mut mesh.uv2 {
            *uv = change(*uv);
        }
        draw.mesh = Arc::new(mesh);
    }
    changed
}

/// The device of the reference, or a failure that says what is missing.
#[track_caller]
fn require_ray_queries(opened: std::result::Result<RtDevice, RayTracingStatus>) -> RtDevice {
    match opened {
        Ok(device) => device,
        Err(status) => panic!(
            "this test needs a Vulkan adapter with ray queries, nothing was compared: {status} \
             (cause {:?}, adapter {:?})",
            status.cause, status.adapter
        ),
    }
}

/// The scene of a case in the path tracer. It comes from the description of the case and not from
/// the frame, which leaves out the meshes that the camera does not see.
struct Reference<'a> {
    device: &'a RtDevice,
    scene: RtScene,
    materials: Vec<RtMaterial>,
    params: PathTracerParams,
}

impl<'a> Reference<'a> {
    /// `clip_from_world` and `eye` are those of the renderer.
    fn new(
        device: &'a RtDevice,
        case: &Case,
        clip_from_world: Mat4,
        eye: [f32; 3],
    ) -> Result<Self> {
        let mut scene = RtScene::new(device, RtSceneLimits::for_device(device.limits()))?;
        let mut materials = Vec::new();
        for (index, quad) in (0_u32..).zip(&case.quads) {
            let positions = quad
                .corners()
                .map(|corner| (quad.centre + corner).to_array());
            let mesh = scene.add_mesh(&RtMeshData {
                positions: &positions,
                indices: RtIndices::U32(&QUAD_INDICES),
                normals: None,
            })?;
            scene.add_instance(&RtInstanceDesc {
                mesh,
                transform: IDENTITY_TRANSFORM,
                mask: 0xff,
                custom_index: index,
                material_index: index,
            })?;
            let black = [0.0; 3];
            let (albedo, emissive) = match quad.kind {
                Kind::Emitter => (black, quad.colour),
                Kind::Receiver | Kind::Blocker => (quad.colour, black),
            };
            materials.push(RtMaterial { albedo, emissive });
        }
        scene.commit()?;
        let params = PathTracerParams {
            inv_view_proj: clip_from_world.inverse().to_cols_array_2d(),
            eye,
            sky_zenith: [case.ambient; 3],
            sky_horizon: [case.ambient; 3],
            max_bounces: case.bounces + 1,
            rr_start: case.bounces + 2,
            t_max: 100.0,
            jitter: false,
            ..PathTracerParams::default()
        };
        Ok(Self {
            device,
            scene,
            materials,
            params,
        })
    }

    /// The index of the quad at the centre of every pixel; `None` for the sky.
    fn quads(&self) -> Result<Vec<Option<usize>>> {
        let world_from_clip = Mat4::from_cols_array_2d(&self.params.inv_view_proj);
        let eye = Vec3::from_array(self.params.eye);
        let centre = |pixel: u32| (pixel as f32 + 0.5) / SIZE as f32 * 2.0 - 1.0;
        let rays: Vec<ProbeRay> = (0..SIZE * SIZE)
            .map(|pixel| {
                let ndc = Vec3::new(centre(pixel % SIZE), -centre(pixel / SIZE), 0.5);
                let direction = (world_from_clip.project_point3(ndc) - eye).normalize();
                let [origin, direction] = [eye, direction].map(|v| v.to_array());
                ProbeRay::new(origin, direction, 0.0, self.params.t_max, 0xff)
            })
            .collect();
        let hits = self.device.cast_rays(&self.scene, &rays)?;
        Ok(hits
            .iter()
            .map(|hit| hit.hit().then_some(hit.custom_index as usize))
            .collect())
    }

    /// The mean radiance over `frames` paths per pixel with `max_bounces`, top row first.
    fn radiance(&self, max_bounces: u32, seed: u32, frames: u32) -> Result<Vec<[f64; 3]>> {
        let params = PathTracerParams {
            max_bounces,
            rr_start: max_bounces + 1,
            seed,
            ..self.params
        };
        let mut tracer = PathTracer::new(self.device, SIZE, SIZE, &self.materials)?;
        while tracer.frame_count() < frames {
            let mut encoder = self
                .device
                .device()
                .create_command_encoder(&Default::default());
            for _ in 0..FRAMES_PER_SUBMIT.min(frames - tracer.frame_count()) {
                tracer.record_frame(&mut encoder, &self.scene, &params)?;
            }
            self.submit(encoder)?;
        }
        let texels = self.read(tracer.output())?;
        ensure!(tracer.read_non_finite_samples()? == 0, "non-finite samples");
        ensure!(
            self.device.status().is_hardware(),
            "{}",
            self.device.status()
        );
        ensure!(
            texels.iter().all(|texel| texel[3] == frames as f32),
            "the reference does not hold {frames} paths per pixel"
        );
        Ok(texels
            .iter()
            .map(|&[red, green, blue, _]| [red, green, blue].map(f64::from))
            .collect())
    }

    fn submit(&self, encoder: wgpu::CommandEncoder) -> Result<()> {
        let index = self.device.queue().submit(Some(encoder.finish()));
        self.device.device().poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: Some(GPU_TIMEOUT),
        })?;
        Ok(())
    }

    /// The texels of an `Rgba32Float` texture of [`SIZE`] x [`SIZE`].
    fn read(&self, texture: &wgpu::Texture) -> Result<Vec<[f32; 4]>> {
        let device = self.device.device();
        let bytes_per_row = SIZE * 16;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reference readback"),
            size: u64::from(bytes_per_row * SIZE),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(SIZE),
                },
            },
            texture.size(),
        );
        self.submit(encoder)?;
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |mapped| {
            mapped.expect("map the readback")
        });
        device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(GPU_TIMEOUT),
        })?;
        let bytes = slice.get_mapped_range().expect("mapped above").to_vec();
        let (texels, _) = bytes.as_chunks::<16>();
        Ok(texels
            .iter()
            .map(|texel| {
                let (channels, _) = texel.as_chunks::<4>();
                [0, 1, 2, 3].map(|channel| f32::from_le_bytes(channels[channel]))
            })
            .collect())
    }
}

/// How far an image is from the reference.
///
/// The error of a pixel is that of its worst channel, `|image - reference| / reference`.
#[derive(Clone, Copy, Debug)]
struct Errors {
    /// Mean over all selected pixels, those on edges included.
    mean: f64,
    /// Share of the selected pixels off the edges whose error is at most [`NEAR`].
    near_share: f64,
    /// Mean of the signed errors of all channels. It shows a bias that noise hides in `mean`.
    signed: f64,
    worst: f64,
    pixels: usize,
    inner_pixels: usize,
}

impl Errors {
    fn meet_target(&self) -> bool {
        self.mean <= TARGET_MEAN && self.near_share >= TARGET_NEAR_SHARE
    }

    fn print(&self, case: &str, what: &str) {
        println!(
            "MEASURED {case}, {what}: mean absolute relative error {:.2}% of {} pixels, {:.2}% of \
             {} inner pixels within {:.0}%, signed mean {:+.2}%, worst {:.1}%",
            self.mean * 100.0,
            self.pixels,
            self.near_share * 100.0,
            self.inner_pixels,
            NEAR * 100.0,
            self.signed * 100.0,
            self.worst * 100.0
        );
    }
}

/// Which pixels of an image count.
struct Selection {
    /// Whether each pixel counts at all.
    pixels: Vec<bool>,
    /// Whether all neighbours of a pixel show the same quad as itself. The rasteriser snaps
    /// vertices to a fraction of a pixel and the path tracer does not, so on an edge the two may
    /// rightly show different surfaces. These pixels count for the mean, but not for the share.
    inner: Vec<bool>,
}

impl Selection {
    /// The pixels that show a quad for which `selects` is true.
    fn new(quads: &[Option<usize>], selects: impl Fn(usize) -> bool) -> Self {
        let edge = SIZE as usize;
        let inner = |pixel: usize| {
            let (column, row) = (pixel % edge, pixel / edge);
            (row.saturating_sub(1)..=(row + 1).min(edge - 1)).all(|y| {
                (column.saturating_sub(1)..=(column + 1).min(edge - 1))
                    .all(|x| quads[y * edge + x] == quads[pixel])
            })
        };
        Self {
            pixels: quads
                .iter()
                .map(|quad| quad.is_some_and(&selects))
                .collect(),
            inner: (0..quads.len()).map(inner).collect(),
        }
    }

    fn compare(&self, image: &[[f64; 3]], reference: &[[f64; 3]]) -> Result<Errors> {
        let (mut sum, mut signed, mut worst) = (0.0, 0.0, 0.0_f64);
        let (mut pixels, mut inner_pixels, mut near) = (0_usize, 0_usize, 0_usize);
        for (index, (image, reference)) in image.iter().zip(reference).enumerate() {
            if !self.pixels[index] {
                continue;
            }
            // Below, the half floats of the renderer lose their precision.
            ensure!(
                reference.iter().all(|value| *value > 1.0e-4),
                "pixel {index} is too dark to compare: {reference:?}"
            );
            let errors = [0, 1, 2].map(|c| (image[c] - reference[c]) / reference[c]);
            let error = errors.iter().fold(0.0, |most: f64, e| most.max(e.abs()));
            sum += error;
            signed += errors.iter().sum::<f64>() / 3.0;
            worst = worst.max(error);
            pixels += 1;
            if self.inner[index] {
                inner_pixels += 1;
                near += usize::from(error <= NEAR);
            }
        }
        ensure!(pixels > 200 && inner_pixels > 100, "only {pixels} pixels");
        Ok(Errors {
            mean: sum / pixels as f64,
            near_share: near as f64 / inner_pixels as f64,
            signed: signed / pixels as f64,
            worst,
            pixels,
            inner_pixels,
        })
    }
}

/// The images of a case before any comparison.
struct Images {
    baked: Baked,
    raster: Raster,
    /// The quad in every pixel.
    quads: Vec<Option<usize>>,
    /// Two independent references.
    halves: [Vec<[f64; 3]>; 2],
}

impl Images {
    /// The mean of both references.
    fn reference(&self) -> Vec<[f64; 3]> {
        let [one, other] = &self.halves;
        let pairs = one.iter().zip(other);
        pairs
            .map(|(one, other)| [0, 1, 2].map(|c| (one[c] + other[c]) / 2.0))
            .collect()
    }
}

/// Opens the ray-tracing device first, so that a host without one fails at once.
fn open_reference_device() -> RtDevice {
    let device = require_ray_queries(RtDevice::open_standalone(&StandaloneOptions::default()));
    println!("MEASURED reference adapter: {}", device.status());
    device
}

fn reference_of<'a>(device: &'a RtDevice, case: &Case, baked: &Baked) -> Result<Reference<'a>> {
    let camera = baked.frame.camera3d.as_ref().context("no camera")?;
    let [x, y, z, _] = camera.world[3];
    Reference::new(device, case, camera_matrix(camera, 1.0)?, [x, y, z])
}

fn render(case: &Case, reference: &Reference<'_>, baked: Baked) -> Result<Images> {
    check_bindings(case, &baked.frame)?;
    let bounces = reference.params.max_bounces;
    println!(
        "MEASURED {}: {} bounces, {} samples per texel, bake noise {:.2}%; reference with \
         max_bounces {bounces}, 2 x {} paths per pixel",
        case.name,
        case.bounces,
        case.samples,
        baked.noise * 100.0,
        case.frames
    );
    Ok(Images {
        raster: Raster::open()?,
        quads: reference.quads()?,
        halves: [
            reference.radiance(bounces, 17, case.frames)?,
            reference.radiance(bounces, 4242, case.frames)?,
        ],
        baked,
    })
}

/// Compares the image with the reference, then does the same with each deliberate fault.
/// `faulty_references` are images of a path tracer with another number of bounces.
///
/// Prints every figure before the first check, so that a failed run shows all of them.
fn check(
    case: &Case,
    name: &str,
    images: &mut Images,
    selection: &Selection,
    faulty_references: &[(&str, Vec<[f64; 3]>)],
) -> Result<()> {
    let reference = images.reference();
    let frame = &images.baked.frame;
    let image = images.raster.draw(case, &images.quads, frame)?;
    let result = selection.compare(&image, &reference)?;
    result.print(name, "baked image against the reference");

    // The halves differ by sqrt(2) of the error of one, and the mean has 1 / sqrt(2) of it.
    let halves = selection.compare(&images.halves[0], &images.halves[1])?;
    let noise = halves.mean / 2.0;
    println!(
        "MEASURED {name}, noise of the reference: {:.2}%",
        noise * 100.0
    );

    let mut faults = Vec::new();
    let scaled = |factor: f64| -> Vec<[f64; 3]> {
        image
            .iter()
            .map(|pixel| pixel.map(|v| v * factor))
            .collect()
    };
    for (what, factor) in [("times pi", PI), ("over pi", 1.0 / PI)] {
        faults.push((what, selection.compare(&scaled(factor), &reference)?));
    }
    type ChangeUv = fn([f32; 2]) -> [f32; 2];
    let changes: [(&str, ChangeUv); 3] = [
        ("u flipped", |[u, v]| [1.0 - u, v]),
        ("v flipped", |[u, v]| [u, 1.0 - v]),
        ("u and v swapped", |[u, v]| [v, u]),
    ];
    for (what, change) in changes {
        let changed = with_uv2(frame, change);
        let wrong = images.raster.draw(case, &images.quads, &changed)?;
        faults.push((what, selection.compare(&wrong, &reference)?));
    }
    for (what, wrong) in faulty_references {
        faults.push((*what, selection.compare(&image, wrong)?));
    }
    for (what, errors) in &faults {
        errors.print(name, &format!("deliberate fault, {what}"));
    }

    ensure!(
        noise <= TARGET_MEAN / 2.0,
        "{name}: the reference is too noisy to judge the bake: {noise}"
    );
    ensure!(
        result.meet_target(),
        "{name}: the baked image misses the target of {TARGET_MEAN} and {TARGET_NEAR_SHARE}: \
         {result:?}"
    );
    for (what, errors) in &faults {
        ensure!(
            !errors.meet_target() && errors.mean >= MISS * TARGET_MEAN,
            "{name}: the comparison would not find this fault, {what}: {errors:?}"
        );
    }
    Ok(())
}

/// A room against the reference. Every pixel shows a quad and every pixel counts.
fn check_room(case: &Case) -> Result<()> {
    let device = open_reference_device();
    let baked = bake(case, case.samples)?;
    let reference = reference_of(&device, case, &baked)?;
    let mut images = render(case, &reference, baked)?;
    ensure!(
        images.quads.iter().all(Option::is_some),
        "the camera sees the sky, which the renderer does not draw"
    );
    let bounces = case.bounces + 1;
    let faulty = [
        // Against fewer bounces the bake has one too many, and the other way round.
        (
            "one bounce too many",
            reference.radiance(bounces - 1, 99, case.frames)?,
        ),
        (
            "one bounce missing",
            reference.radiance(bounces + 1, 99, case.frames)?,
        ),
    ];
    let everything = Selection::new(&images.quads, |_| true);
    check(case, case.name, &mut images, &everything, &faulty)
}

#[test]
#[ignore = "requires a Vulkan adapter with ray queries"]
fn a_baked_room_with_an_emitter_matches_the_path_tracer() -> Result<()> {
    check_room(&emitter_room())
}

#[test]
#[ignore = "requires a Vulkan adapter with ray queries"]
fn a_baked_room_with_a_sky_opening_matches_the_path_tracer() -> Result<()> {
    check_room(&sky_room())
}

/// Orientation, and no bleeding between neighbours in the map.
///
/// Only the pixels of the panels count, each panel on its own. The rest is the background and the
/// edge of the black wall, which are black and so have no relative error, and the plates, which
/// hold no map. The rooms compare an unlit plate.
#[test]
#[ignore = "requires a Vulkan adapter with ray queries"]
fn regions_side_by_side_keep_their_orientation_and_their_light() -> Result<()> {
    let case = neighbours();
    let device = open_reference_device();
    let baked = bake(&case, case.samples)?;
    check_adjacent(&baked.frame)?;
    let reference = reference_of(&device, &case, &baked)?;
    let mut images = render(&case, &reference, baked)?;
    for panel in ["bright", "dark"] {
        let selection = Selection::new(&images.quads, |quad| case.quads[quad].id == panel);
        let name = format!("{}, {panel} panel", case.name);
        check(&case, &name, &mut images, &selection, &[])?;
    }
    Ok(())
}

/// Runs without a GPU: the scenes load, bake without a warning and are bound as the tests assume.
#[test]
fn the_scenes_bake_and_bind_their_regions() -> Result<()> {
    for case in [emitter_room(), sky_room(), neighbours()] {
        let baked = bake(&case, 64).context(case.name)?;
        check_bindings(&case, &baked.frame).context(case.name)?;
        ensure!(!baked.frame.meshes.is_empty() && baked.frame.lights.is_empty());
        if case.name == neighbours().name {
            check_adjacent(&baked.frame)?;
        }
    }
    Ok(())
}

/// Runs without a GPU: a host that cannot trace the reference is a failure, with the reason.
#[test]
#[should_panic(
    expected = "needs a Vulkan adapter with ray queries, nothing was compared: \
                           ray tracing unavailable: no VK_KHR_ray_query"
)]
fn a_host_without_ray_queries_fails() {
    let _device = require_ray_queries(Err(RayTracingStatus {
        tier: RayTracingTier::Unavailable,
        cause: Some(RtUnavailableCause::MissingAdapterFeature),
        reason: Some("no VK_KHR_ray_query".to_owned()),
        adapter: None,
    }));
}
