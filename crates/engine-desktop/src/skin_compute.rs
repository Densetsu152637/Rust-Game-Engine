//! Experimental synchronous compute deformation for native hosts.

use crate::GpuContext;
use engine_project::simulation::skin_compute::{SkinCompute, SkinInput, SkinOutput, SkinSource};
use glam::Vec3;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use wgpu::BufferUsages as Usage;

const SOURCE: &str = include_str!("skin_compute.wgsl");
const LANES: u32 = 64;
type Vertex = [[f32; 4]; 4];
type Joint = [[[f32; 4]; 4]; 2];
type Pose = [[f32; 4]; 2];

/// A compute pipeline on the host's existing device.
pub struct GpuSkin {
    gpu: GpuContext,
    pipeline: wgpu::ComputePipeline,
    failed: AtomicBool,
    buffers: Mutex<Option<Buffers>>,
}

impl GpuSkin {
    /// Check compute support and prepare a pipeline. Keep CPU skinning on failure.
    ///
    /// # Errors
    /// Returns a diagnostic for missing device capabilities or pipeline validation errors.
    pub fn new(gpu: &GpuContext) -> Result<Self, String> {
        let flags = gpu.adapter.get_downlevel_capabilities().flags;
        let device = &gpu.device;
        let limits = device.limits();
        if !flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            || limits.max_compute_workgroup_size_x < LANES
            || limits.max_compute_invocations_per_workgroup < LANES
            || limits.max_storage_buffers_per_shader_stage < 3
            || limits.max_bindings_per_bind_group < 3
            || limits.max_bind_groups == 0
        {
            return Err("skin compute requires three storage buffers and 64 lanes".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("skin deformation"),
            source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("skin deformation"),
            layout: None,
            module: &module,
            entry_point: Some("deform"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(error.to_string());
        }
        Ok(Self {
            gpu: gpu.clone(),
            pipeline,
            failed: AtomicBool::new(false),
            buffers: Mutex::new(None),
        })
    }

    /// Insert the returned resource in the runtime world to enable GPU skinning.
    pub fn into_resource(self) -> SkinCompute {
        SkinCompute(Box::new(move |input| self.deform(input)))
    }

    /// Run one bounded synchronous pose. Returns `None` to request CPU fallback.
    pub fn deform(&self, input: SkinInput<'_>) -> Option<SkinOutput> {
        // One bounded slot per device wrapper. Contention takes the CPU path.
        let mut slot = self.buffers.try_lock().ok()?;
        let count = input.source.positions.len();
        if self.failed.load(Ordering::Acquire)
            || !(1..=1_000_000).contains(&count)
            || !(1..=4096).contains(&input.matrices.len())
            || input.source.normals.len() != count
            || input.source.joints.len() != count
            || input.source.weights.len() != count
        {
            return None;
        }
        let limits = self.gpu.device.limits();
        let groups = (count as u32).div_ceil(LANES);
        let vertex_bytes = (count * size_of::<Vertex>()) as u64;
        let joint_bytes = (input.matrices.len() * size_of::<Joint>()) as u64;
        let bound = limits.max_storage_buffer_binding_size;
        let capacity = limits.max_buffer_size.min(bound);
        if groups > limits.max_compute_workgroups_per_dimension
            || vertex_bytes.max(joint_bytes) > capacity
        {
            return None;
        }
        self.gpu.check_errors().ok()?;
        let palette = pack_palette(input.matrices)?;
        if slot
            .as_ref()
            .is_some_and(|b| b.vertices.size() != vertex_bytes || b.joints.size() != joint_bytes)
        {
            *slot = None;
        }
        let buffers = slot.get_or_insert_with(|| Buffers::new(self, vertex_bytes, joint_bytes));
        let queue = &self.gpu.queue;
        let mut upload_bytes = joint_bytes;
        if !buffers.matches(input.source) {
            let vertices = pack_vertices(input)?;
            queue.write_buffer(&buffers.vertices, 0, bytemuck::cast_slice(&vertices));
            buffers.source = Arc::downgrade(input.source);
            upload_bytes += vertex_bytes;
        }
        queue.write_buffer(&buffers.joints, 0, bytemuck::cast_slice(&palette));
        let Some(mut result) = self.dispatch(buffers, groups) else {
            // Never map or overwrite a timed-out buffer again.
            self.failed.store(true, Ordering::Release);
            *slot = None;
            return None;
        };
        result.upload_bytes = upload_bytes;
        Some(result)
    }

    fn dispatch(&self, buffers: &Buffers, groups: u32) -> Option<SkinOutput> {
        let device = &self.gpu.device;
        let mut encoder = device.create_command_encoder(&Default::default());
        let queries = buffers.timing.as_ref().map(|(queries, _)| queries);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("skin pose"),
                timestamp_writes: queries.map(|query_set| wgpu::ComputePassTimestampWrites {
                    query_set,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: Some(1),
                }),
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &buffers.group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        let size = buffers.output.size();
        let readback = &buffers.readback;
        encoder.copy_buffer_to_buffer(&buffers.output, 0, readback, 0, size);
        if let Some((queries, resolve)) = &buffers.timing {
            encoder.resolve_query_set(queries, 0..2, resolve, 0);
            encoder.copy_buffer_to_buffer(resolve, 0, readback, size, 16);
        }
        let submission = self.gpu.queue.submit([encoder.finish()]);
        read_pose(&self.gpu, readback, submission, queries.is_some())
    }
}

struct Buffers {
    source: Weak<SkinSource>,
    vertices: wgpu::Buffer,
    joints: wgpu::Buffer,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    group: wgpu::BindGroup,
    timing: Option<(wgpu::QuerySet, wgpu::Buffer)>,
}

impl Buffers {
    // The weak reference reserves the identity without retaining removed geometry.
    // Arc::make_mut detaches even a sole strong owner when a weak observer exists.
    fn matches(&self, source: &Arc<SkinSource>) -> bool {
        self.source.ptr_eq(&Arc::downgrade(source))
    }

    fn new(backend: &GpuSkin, vertex_bytes: u64, joint_bytes: u64) -> Self {
        let device = &backend.gpu.device;
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("skin pose"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let size = vertex_bytes / size_of::<Vertex>() as u64 * size_of::<Pose>() as u64;
        let vertices = buffer(vertex_bytes, Usage::STORAGE | Usage::COPY_DST);
        let joints = buffer(joint_bytes, Usage::STORAGE | Usage::COPY_DST);
        let output = buffer(size, Usage::STORAGE | Usage::COPY_SRC);
        let layout = backend.pipeline.get_bind_group_layout(0);
        let inputs = binding(0, &vertices);
        let entries = [inputs, binding(1, &joints), binding(2, &output)];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("skin pose"),
            layout: &layout,
            entries: &entries,
        });
        let timed = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let timing = timed.then(|| {
            let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("skin duration"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            });
            let resolve = buffer(16, Usage::QUERY_RESOLVE | Usage::COPY_SRC);
            (queries, resolve)
        });
        Self {
            source: Weak::new(),
            vertices,
            joints,
            output,
            readback: buffer(size + 16, Usage::COPY_DST | Usage::MAP_READ),
            group,
            timing,
        }
    }
}

fn binding(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn pack_palette(matrices: &[glam::Mat4]) -> Option<Vec<Joint>> {
    matrices
        .iter()
        .map(|matrix| {
            if !matrix.is_finite() || matrix.determinant().abs() <= 1e-12 {
                return None;
            }
            let normal = matrix.inverse().transpose();
            normal
                .is_finite()
                .then(|| [matrix.to_cols_array_2d(), normal.to_cols_array_2d()])
        })
        .collect()
}

fn pack_vertices(input: SkinInput<'_>) -> Option<Vec<Vertex>> {
    (0..input.source.positions.len())
        .map(|i| {
            let p = input.source.positions[i];
            let n = input.source.normals[i];
            let weights = input.source.weights[i];
            let total: f32 = weights.iter().sum();
            let joints = input.source.joints[i];
            if !p.is_finite()
                || !n.is_finite()
                || !total.is_finite()
                || total <= 1e-6
                || weights.iter().any(|&w| w < 0.)
                || joints
                    .iter()
                    .any(|&j| usize::from(j) >= input.matrices.len())
            {
                return None;
            }
            Some([
                p.extend(1.).to_array(),
                n.extend(0.).to_array(),
                joints.map(f32::from),
                weights.map(|w| w / total),
            ])
        })
        .collect()
}

fn read_pose(
    gpu: &GpuContext,
    buffer: &wgpu::Buffer,
    submission: wgpu::SubmissionIndex,
    timed: bool,
) -> Option<SkinOutput> {
    let slice = buffer.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(2)),
        })
        .ok()?;
    receiver.try_recv().ok()?.ok()?;
    gpu.check_errors().ok()?;
    let view = slice.get_mapped_range().ok()?;
    let (data, timestamps) = view.split_at(view.len() - 16);
    let gpu_ns = if timed {
        let ticks: &[u64] = bytemuck::try_cast_slice(timestamps).ok()?;
        let period = f64::from(gpu.queue.get_timestamp_period());
        ticks[1]
            .checked_sub(ticks[0])
            .map(|n| (n as f64 * period) as u64)
    } else {
        None
    };
    let poses: &[Pose] = bytemuck::try_cast_slice(data).ok()?;
    let mut positions = Vec::with_capacity(poses.len());
    let mut normals = Vec::with_capacity(poses.len());
    for [p, n] in poses {
        let position = Vec3::from_slice(p);
        let normal = Vec3::from_slice(n);
        if !position.is_finite() || !normal.is_finite() {
            return None;
        }
        positions.push(position);
        normals.push(normal.normalize_or_zero());
    }
    drop(view);
    buffer.unmap();
    Some(SkinOutput {
        positions,
        normals,
        gpu_ns,
        upload_bytes: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_is_valid_and_inputs_follow_reference_constraints() {
        let module = naga::front::wgsl::parse_str(SOURCE).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
        assert_eq!(size_of::<Vertex>(), 64);
        assert_eq!(size_of::<Joint>(), 128);
        assert_eq!(size_of::<Pose>(), 32);
        assert!(pack_palette(&[glam::Mat4::ZERO]).is_none());
        let mut source = Arc::new(SkinSource {
            positions: vec![Vec3::X],
            normals: vec![Vec3::Y],
            joints: vec![[0; 4]],
            weights: vec![[2., 0., 2., 0.]],
        });
        let pack = |source: &Arc<SkinSource>| {
            pack_vertices(SkinInput {
                source,
                matrices: &[glam::Mat4::IDENTITY],
            })
        };
        assert_eq!(pack(&source).unwrap()[0][3], [0.5, 0., 0.5, 0.]);
        let old = Arc::downgrade(&source);
        Arc::make_mut(&mut source).weights[0] = [f32::NAN; 4];
        assert!(old.upgrade().is_none());
        assert!(pack(&source).is_none());
        Arc::make_mut(&mut source).weights[0] = [1.; 4];
        Arc::make_mut(&mut source).joints[0] = [1; 4];
        assert!(pack(&source).is_none());
    }

    #[test]
    #[ignore = "requires a native compute adapter"]
    fn gpu_skin_replaces_equal_size_sources_and_falls_back_when_busy() {
        let gpu = GpuContext::headless_with_options(&crate::WgpuOptions::default()).unwrap();
        let backend = GpuSkin::new(&gpu).unwrap();
        let make = |p| {
            Arc::new(SkinSource {
                positions: vec![p],
                normals: vec![Vec3::Z],
                joints: vec![[0; 4]],
                weights: vec![[1.; 4]],
            })
        };
        let first = make(Vec3::X);
        let second = make(Vec3::Y);
        let deform = |source: &Arc<SkinSource>| {
            backend.deform(SkinInput {
                source,
                matrices: &[glam::Mat4::IDENTITY],
            })
        };
        assert_eq!(deform(&first).unwrap().upload_bytes, 192);
        let guard = backend.buffers.lock().unwrap();
        assert!(deform(&second).is_none());
        drop(guard);
        assert_eq!(deform(&first).unwrap().upload_bytes, 128);
        let changed = deform(&second).unwrap();
        assert_eq!(changed.upload_bytes, 192);
        assert_eq!(changed.positions, [Vec3::Y]);
        backend.failed.store(true, Ordering::Release);
        assert!(deform(&first).is_none());
    }
}
