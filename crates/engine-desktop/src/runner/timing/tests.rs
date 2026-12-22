use super::{summary::Stats, *};

const MS: Duration = Duration::from_millis(1);

/// Present one frame that took `present` and ended at `finished`.
fn present(recorder: &mut Recorder, finished: Instant, present: Duration, acquire: Duration) {
    recorder.presented(finished - present, finished, acquire);
}

#[test]
fn a_frame_carries_every_phase_since_the_redraw_began() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(8);
    present(&mut recorder, start, MS, Duration::ZERO);
    recorder.ticked(MS * 2);
    recorder.extracted(MS);
    recorder.ticked(MS * 3);
    recorder.extracted(MS);
    present(&mut recorder, start + MS * 16, MS * 6, MS * 4);
    assert_eq!(
        recorder.samples[1],
        FrameSample {
            frame: 1,
            ticks: 2,
            simulation_ns: 5_000_000,
            sync_wait_ns: 0,
            extraction_ns: 2_000_000,
            present_cpu_ns: 2_000_000,
            acquire_wait_ns: 4_000_000,
            gpu_span_ns: None,
            frame_ns: Some(16_000_000),
            input_to_present_ns: None,
        }
    );
    // The next frame starts from zero.
    assert_eq!(recorder.current, FrameSample::default());
}

#[test]
fn a_gap_has_no_frame_interval_and_no_input_latency() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(8);
    present(&mut recorder, start, MS, Duration::ZERO);
    recorder.input.arrived(start);
    recorder.ticked(MS);
    recorder.input.sampled();
    recorder.skipped();
    present(&mut recorder, start + MS * 500, MS, Duration::ZERO);
    let sample = recorder.samples[1];
    assert_eq!((sample.ticks, sample.simulation_ns), (0, 0));
    assert_eq!((sample.frame_ns, sample.input_to_present_ns), (None, None));
}

/// A present on the render thread from `started` to `finished`.
fn sample(frame: u64, started: Instant, finished: Instant) -> Option<PresentSample> {
    Some(PresentSample {
        started,
        finished,
        acquire: MS,
        gpu: vec![(frame, 7)],
    })
}

#[test]
fn an_overlapped_frame_keeps_its_own_phases_and_the_wait_is_not_simulation() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(8);
    recorder.input.arrived(start);
    recorder.input.sampled();
    recorder.ticked(MS * 2);
    assert_eq!(recorder.sent(), 0);
    // The next redraw's first tick takes 9 ms, 4 of them waiting for frame 0.
    recorder.input.arrived(start + MS * 5);
    recorder.input.sampled();
    recorder.waited(MS * 4);
    recorder.returned(sample(0, start + MS * 3, start + MS * 10));
    recorder.ticked(MS * 9);
    recorder.extracted(MS);
    assert_eq!(recorder.sent(), 1);
    recorder.returned(sample(1, start + MS * 12, start + MS * 20));
    let [first, second] = [recorder.samples[0], recorder.samples[1]];
    assert_eq!((first.simulation_ns, first.sync_wait_ns), (2_000_000, 0));
    assert_eq!(first.input_to_present_ns, Some(10_000_000));
    assert_eq!(first.gpu_span_ns, Some(7));
    assert_eq!(
        second,
        FrameSample {
            frame: 1,
            ticks: 1,
            simulation_ns: 5_000_000,
            sync_wait_ns: 4_000_000,
            extraction_ns: 1_000_000,
            present_cpu_ns: 7_000_000,
            acquire_wait_ns: 1_000_000,
            gpu_span_ns: Some(7),
            frame_ns: Some(10_000_000),
            input_to_present_ns: Some(15_000_000),
        }
    );
    assert!(recorder.report(None).pipelined);
}

#[test]
fn an_overlapped_frame_that_was_not_shown_is_a_gap_and_keeps_the_redraw_in_progress() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(8);
    recorder.sent();
    recorder.returned(sample(0, start, start + MS));
    recorder.sent();
    recorder.ticked(MS * 3);
    recorder.returned(None);
    assert_eq!(recorder.presented, 1);
    assert_eq!(recorder.current.simulation_ns, 3_000_000);
    recorder.sent();
    recorder.returned(sample(1, start + MS * 50, start + MS * 51));
    assert_eq!(recorder.samples[1].frame_ns, None);
    // A window resumed while a frame was in flight: the next interval is a gap too.
    recorder.sent();
    recorder.skipped();
    recorder.returned(sample(2, start + MS * 52, start + MS * 53));
    recorder.sent();
    recorder.returned(sample(3, start + MS * 90, start + MS * 91));
    assert_eq!(recorder.samples[2].frame_ns, None);
    assert_eq!(recorder.samples[3].frame_ns, None);
    // Nothing is in flight: a stray return changes nothing.
    recorder.returned(None);
    assert_eq!(recorder.presented, 4);
}

#[test]
fn input_latency_runs_from_the_first_press_to_the_first_frame_after_its_tick() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(8);
    recorder.input.arrived(start);
    recorder.input.arrived(start + MS);
    // No tick ran before this frame, so it cannot show the press.
    present(&mut recorder, start + MS * 5, MS, Duration::ZERO);
    recorder.input.sampled();
    // Arrived after the tick read the input: shown by a later frame.
    recorder.input.arrived(start + MS * 8);
    present(&mut recorder, start + MS * 10, MS, Duration::ZERO);
    recorder.input.sampled();
    present(&mut recorder, start + MS * 20, MS, Duration::ZERO);
    let latencies: Vec<_> = recorder
        .samples
        .iter()
        .map(|sample| sample.input_to_present_ns)
        .collect();
    assert_eq!(latencies, [None, Some(10_000_000), Some(12_000_000)]);
}

#[test]
fn late_gpu_times_find_their_frame_after_older_frames_were_dropped() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(2);
    for frame in 0..4 {
        present(&mut recorder, start + MS * frame, MS, Duration::ZERO);
    }
    recorder.gpu_finished(0, 10); // dropped
    recorder.gpu_finished(3, 30);
    recorder.gpu_finished(9, 90); // never presented
    let times: Vec<_> = recorder
        .samples
        .iter()
        .map(|s| (s.frame, s.gpu_span_ns))
        .collect();
    assert_eq!(times, [(2, None), (3, Some(30))]);
    let report = recorder.report(None);
    assert_eq!((report.frames_presented, report.frames_dropped), (4, 2));
}

#[test]
fn statistics_use_nearest_rank_percentiles() {
    let stats = Stats::of((1..=100).rev().map(|ms| ms * 1_000_000).collect()).unwrap();
    assert_eq!(
        stats,
        Stats {
            count: 100,
            mean: 50.5,
            p50: 50.0,
            p95: 95.0,
            p99: 99.0,
            max: 100.0,
        }
    );
    assert_eq!(Stats::of(vec![2_000_000]).unwrap().p50, 2.0);
    assert_eq!(Stats::of(Vec::new()), None);
}

#[test]
fn the_summaries_skip_warm_up_and_separate_frames_with_ticks() {
    let start = Instant::now() + MS * 100;
    let mut recorder = Recorder::new(1_000);
    for frame in 0..WARMUP_FRAMES as u32 + 4 {
        if frame % 2 == 0 {
            recorder.ticked(MS * 3);
        }
        present(&mut recorder, start + MS * frame, MS, Duration::ZERO);
    }
    let mut bytes = Vec::new();
    write_report(&mut bytes, &recorder.report(None)).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(report["schema"], SCHEMA);
    assert_eq!(report["frames"].as_array().unwrap().len(), 124);
    assert_eq!(report["all_frames"]["frames"], 4);
    assert_eq!(report["all_frames"]["simulation_ms"]["p50"], 0.0);
    assert_eq!(report["frames_with_ticks"]["frames"], 2);
    assert_eq!(report["frames_with_ticks"]["ticks"], 2);
    assert_eq!(report["frames_with_ticks"]["simulation_ms"]["p50"], 3.0);
    assert!(report["all_frames"]["gpu_span_ms"].is_null());
}

#[test]
fn timing_off_measures_nothing_and_writes_nothing() {
    let mut timing = FrameTiming::default();
    assert!(!timing.is_on());
    assert!(timing.clock().is_none());
    let mut requirements = GpuRequirements::default();
    timing.request_features(&mut requirements).unwrap();
    assert!(requirements.requests().is_empty());
    timing.finish(None).unwrap();
}

#[test]
fn timing_on_writes_its_file_even_without_a_window() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("timing.json");
    let mut timing = FrameTiming::to_file(path.clone()).unwrap();
    let mut requirements = GpuRequirements::default();
    timing.request_features(&mut requirements).unwrap();
    assert_eq!(requirements.requests()[0].optional, gpu_timer_features());
    assert!(requirements.requests()[0].required.is_empty());
    timing.finish(None).unwrap();
    assert!(!timing.is_on());
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(report["frames_presented"], 0);
    assert!(report["context"].is_null());
}

#[test]
fn an_unusable_path_fails_before_the_run_and_names_the_variable() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing").join("timing.json");
    let error = format!("{:#}", FrameTiming::to_file(missing).err().unwrap());
    assert!(error.contains(FRAME_TIMING_ENV_VAR), "{error}");
}
