//! Experimental synchronous compute deformation for native hosts.

use crate::GpuContext;
use engine_project::simulation::skin_compute::{SkinCompute, SkinInput, SkinOutput};
use glam::Vec3;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wgpu::{BufferUsages as Usage, util::DeviceExt};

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
        })
    }

    /// Insert the returned resource in the runtime world to enable GPU skinning.
    pub fn into_resource(self) -> SkinCompute {
        SkinCompute(Box::new(move |input| self.deform(input)))
    }

    /// Run one bounded synchronous pose. Returns `None` to request CPU fallback.
    pub fn deform(&self, input: SkinInput<'_>) -> Option<SkinOutput> {
        let count = input.positions.len();
        if self.failed.load(Ordering::Acquire)
            || !(1..=1_000_000).contains(&count)
            || !(1..=4096).contains(&input.matrices.len())
            || input.normals.len() != count
            || input.joints.len() != count
            || input.weights.len() != count
        {
            return None;
        }
        let limits = self.gpu.device.limits();
        let groups = (count as u32).div_ceil(LANES);
        let vertex_bytes = count * size_of::<Vertex>();
        let bytes = vertex_bytes.max(input.matrices.len() * size_of::<Joint>());
        let bound = limits.max_storage_buffer_binding_size;
        let capacity = limits.max_buffer_size.min(bound);
        if groups > limits.max_compute_workgroups_per_dimension || bytes as u64 > capacity {
            return None;
        }
        let palette = pack_palette(input.matrices)?;
        let vertices = pack_vertices(input)?;
        let result = self.dispatch(&vertices, &palette, groups);
        if result.is_none() {
            // A timeout must not build up more outstanding submissions.
            self.failed.store(true, Ordering::Release);
        }
        result
    }

    fn dispatch(&self, vertices: &[Vertex], palette: &[Joint], groups: u32) -> Option<SkinOutput> {
        let device = &self.gpu.device;
        let upload = |contents| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skin input"),
                contents,
                usage: Usage::STORAGE,
            })
        };
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("skin output"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let size = (vertices.len() * size_of::<Pose>()) as u64;
        let source = upload(bytemuck::cast_slice(vertices));
        let joints = upload(bytemuck::cast_slice(palette));
        let output = buffer(size, Usage::STORAGE | Usage::COPY_SRC);
        let layout = self.pipeline.get_bind_group_layout(0);
        let inputs = binding(0, &source);
        let entries = [inputs, binding(1, &joints), binding(2, &output)];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("skin pose"),
            layout: &layout,
            entries: &entries,
        });
        let timed = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let queries = timed.then(|| {
            device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("skin duration"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            })
        });
        let readback = buffer(size + 16, Usage::COPY_DST | Usage::MAP_READ);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("skin pose"),
                timestamp_writes: queries.as_ref().map(|query_set| {
                    wgpu::ComputePassTimestampWrites {
                        query_set,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    }
                }),
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
        if let Some(queries) = queries {
            let resolve = buffer(16, Usage::QUERY_RESOLVE | Usage::COPY_SRC);
            encoder.resolve_query_set(&queries, 0..2, &resolve, 0);
            encoder.copy_buffer_to_buffer(&resolve, 0, &readback, size, 16);
        }
        let submission = self.gpu.queue.submit([encoder.finish()]);
        let mut result = read_pose(&self.gpu, &readback, submission, timed)?;
        result.upload_bytes = source.size() + joints.size();
        Some(result)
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
    (0..input.positions.len())
        .map(|i| {
            let p = input.positions[i];
            let n = input.normals[i];
            let weights = input.weights[i];
            let total: f32 = weights.iter().sum();
            let joints = input.joints[i];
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
        let mut input = SkinInput {
            positions: &[Vec3::X],
            normals: &[Vec3::Y],
            joints: &[[0; 4]],
            weights: &[[2., 0., 2., 0.]],
            matrices: &[glam::Mat4::IDENTITY],
        };
        assert_eq!(pack_vertices(input).unwrap()[0][3], [0.5, 0., 0.5, 0.]);
        input.weights = &[[f32::NAN; 4]];
        assert!(pack_vertices(input).is_none());
        input.weights = &[[1.; 4]];
        input.joints = &[[1; 4]];
        assert!(pack_vertices(input).is_none());
    }
}
