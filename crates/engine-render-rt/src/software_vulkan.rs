//! Direct ray-query readback for CI. Never construct or advertise a hardware tier.

use crate::device::{Core, Health, experimental_features_token};
use crate::layout::scene_bind_group_layout;
use crate::probe::ProbeKernel;
use std::sync::Arc;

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
    let probe = ProbeKernel::new(&core);
    let report = crate::selftest::run(&core, &probe).unwrap();
    eprintln!("Software ray readback {report:?}");
    assert!(report.expected_hits > 0 && report.expected_misses > 0);
    assert_eq!(report.matched_hits, report.expected_hits);
    assert_eq!(report.rays, report.matched_hits + report.expected_misses);
}
