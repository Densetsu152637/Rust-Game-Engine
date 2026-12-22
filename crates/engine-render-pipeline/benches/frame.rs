//! Per-frame cost of `ScenePipeline::render_view_with_visibility`, with the
//! allocations of the rendering thread.
//!
//! Run with `cargo bench -p engine-render-pipeline --bench frame` on a real
//! adapter. Every sample is one frame and allocation figures are per frame. The
//! `record_*` benchmarks time the CPU work of one frame, from the call to its
//! last queue submission; the previous frame's GPU work finishes before the
//! timer starts. The `complete_*` benchmarks also wait for the GPU.

use divan::{AllocProfiler, Bencher};
use engine_render_pipeline::visibility::MeshVisibility;
use engine_render_pipeline::{
    Decal, EngineVertex, FeatureOverrides, GpuContext, GpuMesh, LightList, MaterialParams, NoHost,
    OutputTarget, PostSettings, SceneFrame, SceneMesh, ScenePipeline, SsrSettings, ViewData,
    ViewId, ViewReport, Viewport, builtin_registry, names,
};
use engine_render_wgpu::WgpuOptions;
use glam::{Mat4, Vec3};
use std::hint::black_box;
use std::sync::Arc;

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

/// Frames measured per benchmark case.
const FRAMES: u32 = 200;
/// Frames rendered before measuring, so that pipelines, targets and motion
/// history exist.
const WARM_UP_FRAMES: usize = 4;
/// Output size of the `record_*` benchmarks.
const RECORD_SIZE: [u32; 2] = [640, 360];
/// Output size of the `complete_*` benchmarks.
const COMPLETE_SIZE: [u32; 2] = [1920, 1080];
/// Half the edge of the small scene meshes.
const SMALL_HALF: f32 = 0.05;
/// Half the edge of the wall that hides them.
const WALL_HALF: f32 = 4.0;

fn main() {
    divan::main();
}

/// A pipeline and the output it renders into.
struct Rig {
    gpu: GpuContext,
    pipeline: ScenePipeline,
    target: OutputTarget,
}

impl Rig {
    fn new(size: [u32; 2]) -> Self {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())
            .expect("the frame benchmarks need a GPU adapter");
        let pipeline = ScenePipeline::new(gpu.clone()).expect("scene pipeline");
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame bench target"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target = OutputTarget {
            view: texture.create_view(&Default::default()),
            format,
            size,
            viewport: Viewport::full(size),
        };
        Self {
            gpu,
            pipeline,
            target,
        }
    }

    fn render(
        &mut self,
        view: &ViewData,
        meshes: &[SceneMesh<'_>],
        visibility: Option<&[MeshVisibility]>,
    ) -> ViewReport {
        let lights = LightList::default();
        let frame = SceneFrame {
            view,
            meshes,
            lights: &lights,
            world: None,
        };
        self.pipeline
            .render_view_with_visibility(&frame, &self.target, &mut NoHost, visibility)
            .expect("rendered frame")
    }

    /// Render the warm-up frames and return the last report.
    fn warm_up(
        &mut self,
        view: &ViewData,
        meshes: &[SceneMesh<'_>],
        visibility: Option<&[MeshVisibility]>,
    ) -> ViewReport {
        let mut report = ViewReport::default();
        for _ in 0..WARM_UP_FRAMES {
            report = self.render(view, meshes, visibility);
            wait(&self.gpu);
        }
        self.gpu.check_errors().expect("valid GPU work");
        report
    }

    /// Time the CPU work of one frame per sample.
    fn record(mut self, bencher: Bencher<'_, '_>, view: &ViewData, meshes: &[SceneMesh<'_>]) {
        self.warm_up(view, meshes, None);
        let gpu = self.gpu.clone();
        bencher
            .with_inputs(|| wait(&gpu))
            .bench_local_values(|()| self.render(view, meshes, None));
        gpu.check_errors().expect("valid GPU work");
    }
}

/// Block until the GPU has finished all submitted work.
fn wait(gpu: &GpuContext) {
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("finished GPU work");
}

fn camera(size: [u32; 2]) -> ViewData {
    let projection = glam::camera::rh::proj::directx::perspective(
        std::f32::consts::FRAC_PI_3,
        size[0] as f32 / size[1] as f32,
        0.1,
        100.0,
    );
    ViewData::new(ViewId::MAIN, Mat4::IDENTITY, projection, size, size).expect("valid view")
}

/// A square in the XY plane facing +Z, split into `cells` by `cells` quads.
fn grid(gpu: &GpuContext, half: f32, cells: u32) -> Arc<GpuMesh> {
    let edge = cells + 1;
    let at = |i: u32| half * (2.0 * i as f32 / cells as f32 - 1.0);
    let vertices: Vec<EngineVertex> = (0..edge * edge)
        .map(|i| EngineVertex {
            position: [at(i % edge), at(i / edge), 0.0],
            uv: [0.0; 2],
            color: [1.0; 4],
            normal: [0.0, 0.0, 1.0],
        })
        .collect();
    let indices: Vec<u32> = (0..cells * cells)
        .flat_map(|i| {
            let low = (i / cells) * edge + i % cells;
            let high = low + edge;
            [low, low + 1, high + 1, low, high + 1, high]
        })
        .collect();
    GpuMesh::from_engine_vertices(&gpu.device, "frame bench grid", &vertices, &indices)
        .expect("valid mesh")
}

/// Draw ids as long as authored ones.
fn ids(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("level/props/entity_{i:06}/mesh"))
        .collect()
}

fn scene_mesh<'a>(id: &'a str, mesh: &Arc<GpuMesh>, position: Vec3) -> SceneMesh<'a> {
    SceneMesh {
        id,
        mesh: mesh.clone(),
        world_from_local: Mat4::from_translation(position),
        shader: None,
        params: MaterialParams {
            unlit: true,
            ..Default::default()
        },
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    }
}

/// One small mesh per id, spread over a square ten units ahead of the camera.
fn scatter<'a>(ids: &'a [String], mesh: &Arc<GpuMesh>) -> Vec<SceneMesh<'a>> {
    let side = (ids.len() as f32).sqrt().ceil() as usize;
    ids.iter()
        .enumerate()
        .map(|(i, id)| {
            let at = |n: usize| 8.0 * ((n as f32 + 0.5) / side as f32 - 0.5);
            scene_mesh(id, mesh, Vec3::new(at(i % side), at(i / side), -10.0))
        })
        .collect()
}

/// A flat decal around the middle of the scattered meshes.
fn decal() -> Decal {
    Decal {
        center: Vec3::new(0.0, 0.0, -10.0),
        ..Default::default()
    }
}

/// CPU frame cost by scene size: motion history keys, sorting and instancing.
#[divan::bench(args = [1, 256, 4096], sample_count = FRAMES, sample_size = 1)]
fn record_meshes(bencher: Bencher<'_, '_>, count: usize) {
    let rig = Rig::new(RECORD_SIZE);
    let ids = ids(count);
    let meshes = scatter(&ids, &grid(&rig.gpu, SMALL_HALF, 1));
    rig.record(bencher, &camera(RECORD_SIZE), &meshes);
}

/// CPU frame cost by the size of the view description. At most 64 decals draw,
/// so from 64 to 1024 only the handling of the submitted list grows.
#[divan::bench(args = [0, 64, 1024], sample_count = FRAMES, sample_size = 1)]
fn record_decals(bencher: Bencher<'_, '_>, count: usize) {
    let rig = Rig::new(RECORD_SIZE);
    let ids = ids(1);
    let meshes = scatter(&ids, &grid(&rig.gpu, SMALL_HALF, 1));
    let mut view = camera(RECORD_SIZE);
    view.decals = vec![decal(); count];
    rig.record(bencher, &view, &meshes);
}

/// A view whose settings turn optional features on and that also carries
/// explicit overrides.
fn feature_view() -> ViewData {
    let mut view = camera(RECORD_SIZE);
    view.post = Some(PostSettings::default());
    view.ssr = Some(SsrSettings::default());
    view.decals = vec![decal()];
    let mut overrides = FeatureOverrides::default();
    overrides.set(names::SHADOWS, false);
    overrides.set(names::CLUSTERS, true);
    view.features = overrides;
    view
}

/// CPU frame cost with post-processing, reflections, a decal and overrides:
/// feature resolution, dispatch and reports.
#[divan::bench(sample_count = FRAMES, sample_size = 1)]
fn record_features(bencher: Bencher<'_, '_>) {
    let rig = Rig::new(RECORD_SIZE);
    let ids = ids(1);
    let meshes = scatter(&ids, &grid(&rig.gpu, SMALL_HALF, 1));
    rig.record(bencher, &feature_view(), &meshes);
}

/// Feature resolution alone; needs no GPU.
#[divan::bench]
fn resolve_features(bencher: Bencher<'_, '_>) {
    let registry = builtin_registry().expect("built-in features");
    let view = feature_view();
    bencher.bench_local(|| registry.resolve(black_box(&view.features)));
}

/// Frame cost including the GPU for 4096 detailed meshes behind a wall, drawn
/// directly (`false`) or culled against the Hi-Z pyramid (`true`).
#[divan::bench(args = [false, true], sample_count = FRAMES, sample_size = 1)]
fn complete_occluded(bencher: Bencher<'_, '_>, hiz: bool) {
    let mut rig = Rig::new(COMPLETE_SIZE);
    let ids = ids(4096);
    let mut meshes = scatter(&ids, &grid(&rig.gpu, SMALL_HALF, 16));
    let wall = grid(&rig.gpu, WALL_HALF, 1);
    meshes.push(scene_mesh("level/wall", &wall, Vec3::new(0.0, 0.0, -2.0)));
    let bounds = |half: f32| Some(([-half, -half, 0.0], [half, half, 0.0]));
    let mut visibility = vec![
        MeshVisibility {
            bounds: bounds(SMALL_HALF),
            occluder: false,
            shadow_mesh: None,
        };
        ids.len()
    ];
    visibility.push(MeshVisibility {
        bounds: bounds(WALL_HALF),
        occluder: true,
        shadow_mesh: None,
    });
    let mut view = camera(COMPLETE_SIZE);
    view.features.set(names::HIZ_VISIBILITY, hiz);
    let report = rig.warm_up(&view, &meshes, Some(&visibility));
    assert_eq!(
        report.visibility.active, hiz,
        "Hi-Z culling state: {:?}",
        report.visibility
    );
    bencher.bench_local(|| {
        let report = rig.render(&view, &meshes, Some(&visibility));
        wait(&rig.gpu);
        report
    });
    rig.gpu.check_errors().expect("valid GPU work");
}
