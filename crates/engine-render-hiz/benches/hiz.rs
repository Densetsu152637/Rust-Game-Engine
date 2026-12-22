//! Cost of building the depth pyramid and answering visibility queries.
//!
//! Run with `cargo bench -p engine-render-hiz` on a real adapter. `record`
//! times the CPU encoding alone, with the allocations of the encoding thread;
//! `cull_*` time encoding, submission and the wait for the GPU, so they are an
//! upper bound of the GPU cost.

use divan::{AllocProfiler, Bencher};
use engine_render_hiz::{HiZKernel, HiZView, VisibilityQuery};
use engine_render_wgpu::{GpuContext, WgpuOptions};

#[global_allocator]
static ALLOC: AllocProfiler = AllocProfiler::system();

/// Encodes measured per benchmark case.
const ENCODES: u32 = 200;
/// Edge of a query rectangle in pixels.
const QUERY_EDGE: u32 = 48;
/// Depth of the whole source image; queries alternate around it.
const SOURCE_DEPTH: f32 = 0.5;

fn main() {
    divan::main();
}

/// A kernel, one view, its source depth and a batch of queries.
struct Rig {
    gpu: GpuContext,
    kernel: HiZKernel,
    view: HiZView,
    depth: wgpu::Texture,
    queries: Vec<VisibilityQuery>,
}

impl Rig {
    /// A 16:9 view of `height` pixels answering `count` queries.
    fn new(height: u32, count: u32) -> Self {
        let gpu = GpuContext::headless_with_options(&WgpuOptions::default())
            .expect("the Hi-Z benchmarks need a GPU adapter");
        let size = [height * 16 / 9, height];
        let kernel = HiZKernel::new(&gpu).expect("Hi-Z support");
        let view = kernel.create_view(&gpu, size, count).expect("Hi-Z view");
        let depth = source_depth(&gpu, size);
        let rig = Self {
            gpu,
            kernel,
            view,
            depth,
            queries: queries(size, count),
        };
        rig.cull();
        rig.gpu.check_errors().expect("valid GPU work");
        rig
    }

    fn encode(&self) -> wgpu::CommandBuffer {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let [width, height] = self.view.size();
        self.kernel
            .encode(
                &self.gpu,
                &mut encoder,
                &self.view,
                &self.depth,
                [0, 0, width, height],
                &self.queries,
            )
            .expect("encoded queries");
        encoder.finish()
    }

    fn cull(&self) {
        self.gpu.queue.submit([self.encode()]);
        self.wait();
    }

    fn wait(&self) {
        self.gpu
            .device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("finished GPU work");
    }
}

/// A depth image cleared to [`SOURCE_DEPTH`].
fn source_depth(gpu: &GpuContext, size: [u32; 2]) -> wgpu::Texture {
    let depth = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hiz bench depth"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = depth.create_view(&Default::default());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hiz bench clear"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(SOURCE_DEPTH),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    gpu.queue.submit([encoder.finish()]);
    depth
}

/// Rectangles spread over the view, alternately in front of and behind the depth.
fn queries(size: [u32; 2], count: u32) -> Vec<VisibilityQuery> {
    (0..count)
        .map(|i| {
            // Odd strides visit the image without a random number generator.
            let x = (i.wrapping_mul(7919) % (size[0] - QUERY_EDGE)) as i32;
            let y = (i.wrapping_mul(104_729) % (size[1] - QUERY_EDGE)) as i32;
            let edge = QUERY_EDGE as i32;
            let depth = if i.is_multiple_of(2) { 0.25 } else { 0.75 };
            VisibilityQuery::new([x, y, x + edge, y + edge], depth, false)
        })
        .collect()
}

/// CPU encoding at 1080p by query count.
#[divan::bench(args = [0, 1024, 65_536], sample_count = ENCODES, sample_size = 1)]
fn record(bencher: Bencher<'_, '_>, count: u32) {
    let rig = Rig::new(1080, count);
    bencher
        .with_inputs(|| {
            // Flush the uploads of the last, never submitted, encode.
            rig.gpu.queue.submit(std::iter::empty());
            rig.wait();
        })
        .bench_local_values(|()| rig.encode());
}

/// Pyramid and 16,384 queries by view height (16:9), including the GPU.
#[divan::bench(args = [720, 1080, 2160], sample_count = ENCODES, sample_size = 1)]
fn cull_by_height(bencher: Bencher<'_, '_>, height: u32) {
    let rig = Rig::new(height, 16_384);
    bencher.bench_local(|| rig.cull());
}

/// Pyramid and queries at 1080p by query count, including the GPU.
#[divan::bench(args = [0, 1024, 65_536], sample_count = ENCODES, sample_size = 1)]
fn cull_by_queries(bencher: Bencher<'_, '_>, count: u32) {
    let rig = Rig::new(1080, count);
    bencher.bench_local(|| rig.cull());
}
