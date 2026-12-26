//! Direct ray-query readback for CI. Never construct or advertise a hardware tier.

use crate::device::{Core, Health, experimental_features_token};
use crate::layout::scene_bind_group_layout;
use crate::probe::ProbeKernel;
use crate::{IDENTITY_TRANSFORM, RtIndices, RtInstanceDesc, RtMeshData, RtScene, RtSceneLimits};
use crate::{kernel, wgsl};
use std::sync::Arc;

// The first ray crosses the triangle interior, the second is outside.
// Neither result is zero, so unwritten output cannot count as a miss.
const VISIBILITY: &str = r#"
@group(1) @binding(0) var<storage, read_write> visibility: array<u32, 2>;

@compute @workgroup_size(2)
fn trace(@builtin(local_invocation_index) index: u32) {
    let origin = vec3<f32>(3.0 * f32(index), 0.0, -1.0);
    let hit = rt_occluded(origin, vec3<f32>(0.0, 0.0, 1.0), 0.0, 2.0, 255u);
    visibility[index] = select(2u, 1u, hit);
}
"#;

fn triangle(core: &Arc<Core>) -> RtScene {
    let limits = RtSceneLimits::for_device(&core.limits);
    let mut scene = RtScene::with_core(core.clone(), limits).unwrap();
    let mesh = scene
        .add_mesh(&RtMeshData {
            positions: &[[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]],
            indices: RtIndices::U32(&[0, 1, 2]),
            normals: None,
        })
        .unwrap();
    scene
        .add_instance(&RtInstanceDesc {
            mesh,
            transform: IDENTITY_TRANSFORM,
            mask: 255,
            custom_index: 0,
            material_index: 0,
        })
        .unwrap();
    scene.commit().unwrap();
    scene
}

fn check_visibility(core: &Arc<Core>) {
    let scene = triangle(core);
    let device = &core.device;
    let label = "software Vulkan visibility";
    let entries = [kernel::storage_buffer_entry(0, false)];
    let layout = kernel::bind_group_layout(device, label, &entries);
    let pipeline = kernel::compute_pipeline(
        device,
        label,
        &[&core.scene_layout, &layout],
        wgsl::compose(0, VISIBILITY),
        "trace",
    );
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: 8,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let group = kernel::bind_group(device, label, &layout, &[output.as_entire_binding()]);
    let groups = [kernel::scene_group(core, &scene).unwrap(), &group];
    let mut encoder = device.create_command_encoder(&Default::default());
    kernel::dispatch(&mut encoder, label, &pipeline, &groups, 1, 1);
    core.submit_and_wait(encoder, label).unwrap();
    let bytes = core.read_buffer(&output, 8, label).unwrap();
    assert_eq!(bytes, [1, 0, 0, 0, 2, 0, 0, 0]);
    eprintln!("Direct software visibility readback passed: one hit, one miss");
}

fn software_adapter(expected: &str) -> wgpu::Adapter {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::VULKAN;
    if expected.starts_with("VROOOM (") && option_env!("ENGINE_BUILD_VULKAN_PROBES") == Some("1") {
        descriptor.flags |= wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER;
    }
    let instance = wgpu::Instance::new(descriptor);
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    assert_eq!(adapters.len(), 1, "expected one isolated Vulkan ICD");
    let adapter = adapters.into_iter().next().unwrap();
    let info = adapter.get_info();
    eprintln!("Software ray query on {info:?}");
    assert_eq!(info.backend, wgpu::Backend::Vulkan);
    assert_eq!(info.device_type, wgpu::DeviceType::Cpu);
    assert_eq!(info.name, expected);
    adapter
}

#[test]
#[ignore = "requires the software Vulkan CI environment"]
fn ray_query_readback() {
    let expected = std::env::var("ENGINE_PARITY_DEVICE").expect("required software Vulkan adapter");
    let adapter = software_adapter(&expected);
    let feature = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    assert!(adapter.features().contains(feature));
    // Bound unrelated defaults first, then require the full ray-query minima.
    let limits = wgpu::Limits::default()
        .or_worse_values_from(&adapter.limits())
        .using_minimum_supported_acceleration_structure_values();
    eprintln!("Software ray query requested limits: {limits:?}");
    let descriptor = wgpu::DeviceDescriptor {
        required_features: feature,
        required_limits: limits,
        experimental_features: experimental_features_token(),
        ..Default::default()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&descriptor)).unwrap();
    let core = Arc::new(Core {
        scene_layout: scene_bind_group_layout(&device),
        limits: device.limits(),
        device,
        queue,
        info: adapter.get_info(),
        health: Arc::new(Health::default()),
    });
    check_visibility(&core);
    // Five scene storage buffers plus the full probe's ray and hit buffers.
    let available = core.limits.max_storage_buffers_per_shader_stage;
    if available < 7 {
        eprintln!("Full RT self-test unsupported: needs 7 storage buffers, available {available}");
        return;
    }
    let probe = ProbeKernel::new(&core);
    let report = crate::selftest::run(&core, &probe).unwrap();
    eprintln!("Software ray readback {report:?}");
    assert!(report.expected_hits > 0 && report.expected_misses > 0);
    assert_eq!(report.matched_hits, report.expected_hits);
    assert_eq!(report.rays, report.matched_hits + report.expected_misses);
}
