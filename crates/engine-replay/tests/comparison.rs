use engine_replay::{Conditions, Sample, Variant, compare};

fn settings() -> Conditions {
    Conditions::new("test", 12, [0; 2], "static")
}

#[test]
fn alternates_after_warmup_and_keeps_partial_counters_unavailable() {
    let mut order = Vec::new();
    let report = compare(settings(), 100, |variant| {
        order.push(variant);
        |index| Sample {
            state: index as u64,
            gpu_ns: Some(7),
            resident_bytes: Some(100 - index as u64),
            gpu_bytes: (index != 2).then_some(9),
            ..Sample::default()
        }
    })
    .unwrap();
    assert_eq!(order, [Variant::Baseline, Variant::Candidate].repeat(6));
    assert_eq!(report.runs.len(), 10);
    for run in &report.runs {
        let mut times: Vec<_> = run.frames.iter().map(|frame| frame.cpu_ns).collect();
        times.sort_unstable();
        assert_eq!(run.count, 100);
        assert_eq!(run.median_ns, times[49]);
        assert_eq!(run.p95_ns, times[94]);
        assert_eq!(run.p99_ns, times[98]);
        assert_eq!(run.peak_resident_bytes, Some(100));
        assert_eq!(run.peak_gpu_bytes, None);
    }
    let json = report.json().unwrap();
    assert!(json.contains("\"gpu_ns\":7"));
    assert!(json.contains("\"allocations\":null"));
}

#[test]
fn a_late_mismatch_invalidates_the_comparison() {
    let mut run = 0;
    let result = compare(settings(), 2, |_| {
        run += 1;
        move |index| Sample {
            state: u64::from(run == 12 && index == 1),
            ..Sample::default()
        }
    });
    assert_eq!(result.unwrap_err(), "Candidate round 5 diverged at frame 1");
}

#[test]
fn rejects_invalid_counts_before_reset() {
    for count in [0, 10_001] {
        assert!(compare(settings(), count, |_| |_| Sample::default()).is_err());
    }
}
