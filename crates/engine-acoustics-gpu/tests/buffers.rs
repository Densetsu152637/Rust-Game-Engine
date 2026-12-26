//! CPU fallback and exact same-adapter comparisons.

mod common;
#[path = "common/hall.rs"]
mod hall;

use engine_acoustics::{
    AcousticState, AcousticsService, BackendKind, BackendPreference, PropagationBackend,
    PropagationSettings, ServiceConfig, ServiceMode,
};
use engine_acoustics_gpu::{GpuBackend, GpuOptions};
use engine_audio::{AudioConfig, AudioEngine};

#[test]
fn unavailable_pooled_tier_selects_cpu_without_a_device() {
    let gpu = GpuBackend::ray_query(GpuOptions {
        deny_ray_query: true,
        ..Default::default()
    })
    .with_buffer_reuse();
    let audio = AudioEngine::offline(AudioConfig::default()).unwrap();
    let config = ServiceConfig {
        preference: BackendPreference::GpuRayQuery,
        mode: ServiceMode::Synchronous,
        update_hz: 15.0,
        reverb_update_hz: 5.0,
        settings: PropagationSettings::default(),
        backends: vec![Box::new(gpu)],
    };
    let publisher = audio.control().acoustic_publisher().unwrap();
    let mut service = AcousticsService::new(config, publisher).unwrap();
    service.set_world(common::shoebox_world(common::REFERENCE_ALPHA, 0.5, 1));
    let request = engine_acoustics::PropagationRequest {
        sequence: 1,
        listener: engine_acoustics::ListenerPose {
            position: [5.0, 1.6, 4.0],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        },
        sources: Vec::new(),
        settings: PropagationSettings::default(),
    };
    service.submit(request).unwrap();
    assert_eq!(service.step_blocking().unwrap().backend, BackendKind::Cpu);
    let status = service.status();
    assert_eq!(status.state, AcousticState::Fallback);
    assert_eq!(status.active, Some(BackendKind::Cpu));
    assert!(status.fallback_reason.is_some());
}

#[test]
fn smoke_hall_replays_on_cpu() {
    let (mut world, door) = hall::hall(false);
    let mut cpu = engine_acoustics::CpuBackend::new(1).unwrap();
    cpu.initialize().unwrap();
    let mut output = Vec::new();
    for index in [1, 3] {
        let (settings, jobs) = hall::frame(&mut world, door, index, false);
        cpu.trace(&world, &settings, &jobs, &mut output).unwrap();
        assert_eq!(output.len(), jobs.len());
        assert_eq!(output[0].bins.len(), settings.bins as usize);
        assert_eq!(output[0].rays, jobs[0].rays);
    }
}

#[test]
#[ignore = "requires a native compute GPU"]
fn dense_hall_reuses_only_completed_active_ranges() {
    let (mut world, door) = hall::hall(true);
    let backend = || {
        GpuBackend::compute(GpuOptions {
            readback_timeout_ms: 10_000,
            ..Default::default()
        })
    };
    let mut fresh = backend();
    let mut pooled = backend().with_buffer_reuse();
    fresh.initialize().unwrap();
    pooled.initialize().unwrap();
    assert_eq!(fresh.info(), pooled.info());
    let mut expected = Vec::new();
    let mut actual = Vec::new();
    let mut high_water = 0;
    for index in [1, 0, 1, 2, 3, 0] {
        let (settings, jobs) = hall::frame(&mut world, door, index, true);
        fresh
            .trace(&world, &settings, &jobs, &mut expected)
            .unwrap();
        pooled.trace(&world, &settings, &jobs, &mut actual).unwrap();
        assert_eq!(actual, expected);
        let rays = vec![([8.1, 1.5, 16.0], [1.0, 0.0, 0.0], 50.0); jobs.len()];
        assert_eq!(
            pooled.raycast_batch(&world, &rays).unwrap(),
            fresh.raycast_batch(&world, &rays).unwrap()
        );
        if high_water != 0 {
            assert_eq!(pooled.dispatch_buffer_allocations(), high_water);
        } else if index == 0 {
            high_water = pooled.dispatch_buffer_allocations();
        }
    }
    assert!(high_water > 0 && high_water < fresh.dispatch_buffer_allocations());
}
