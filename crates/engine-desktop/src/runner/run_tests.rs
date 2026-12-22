use super::shutdown::combine;
use super::*;
use anyhow::anyhow;

#[test]
fn combine_passes_through_two_successes() {
    assert!(combine(Ok(()), Ok(())).is_ok());
}

#[test]
fn combine_surfaces_a_cleanup_failure_after_success() {
    let error = combine(Ok(()), Err(anyhow!("cleanup broke"))).unwrap_err();
    assert_eq!(error.to_string(), "cleanup broke");
}

#[test]
fn combine_keeps_the_primary_error_when_cleanup_succeeds() {
    let error = combine(Err(anyhow!("tick failed")), Ok(())).unwrap_err();
    assert_eq!(error.to_string(), "tick failed");
}

#[test]
fn combine_reports_both_failures_with_the_primary_first() {
    let error = combine(Err(anyhow!("tick failed")), Err(anyhow!("gpu idle failed"))).unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.starts_with("cleanup also failed: gpu idle failed"),
        "{text}"
    );
    assert!(text.ends_with("tick failed"), "{text}");
}

#[test]
fn fixed_delta_is_one_sixtieth_of_a_second() {
    assert_eq!(FIXED_DELTA, 1.0 / 60.0);
    assert!((FIXED_DELTA * 60.0 - 1.0).abs() < 1e-12);
}

#[test]
fn default_options_describe_a_native_open_ended_run() {
    let options = RunOptions::default();
    assert!(!options.headless);
    assert_eq!(options.ticks, 1_000_000);
    assert!(options.inputs.is_empty());
    assert!(options.user_data.is_none());
    assert!(options.shutdown.is_none());
    assert_eq!(options.pipelined, cfg!(not(target_os = "macos")));
}

#[test]
fn the_environment_overrides_pipelining_and_rejects_other_values() {
    for option in [false, true] {
        for unset in [None, Some(""), Some("  ")] {
            assert_eq!(resolve_pipelined(option, unset).unwrap(), option);
        }
        assert!(!resolve_pipelined(option, Some("0")).unwrap());
        assert!(resolve_pipelined(option, Some(" 1 ")).unwrap());
    }
    let error = resolve_pipelined(true, Some("yes"))
        .unwrap_err()
        .to_string();
    assert!(error.contains(PIPELINED_ENV_VAR), "{error}");
}

#[test]
fn explicit_backends_win_over_the_environment() {
    assert_eq!(
        resolve_wgpu_backends(Some(WgpuBackends::Dx12), Some("vulkan")).unwrap(),
        WgpuBackends::Dx12
    );
    assert_eq!(
        resolve_wgpu_backends(Some(WgpuBackends::Gl), Some("garbage")).unwrap(),
        WgpuBackends::Gl
    );
}

#[test]
fn environment_selects_the_graphics_api_case_insensitively() {
    for (value, expected) in [
        ("vulkan", WgpuBackends::Vulkan),
        (" DX12 ", WgpuBackends::Dx12),
        ("Metal", WgpuBackends::Metal),
        ("gl", WgpuBackends::Gl),
        ("all", WgpuBackends::All),
        ("wgpu", WgpuBackends::Primary),
        ("auto", WgpuBackends::Primary),
    ] {
        assert_eq!(
            resolve_wgpu_backends(None, Some(value)).unwrap(),
            expected,
            "{value}"
        );
    }
}

#[test]
fn unset_or_blank_environment_defaults_to_primary() {
    assert_eq!(
        resolve_wgpu_backends(None, None).unwrap(),
        WgpuBackends::Primary
    );
    assert_eq!(
        resolve_wgpu_backends(None, Some("  ")).unwrap(),
        WgpuBackends::Primary
    );
}

#[test]
fn unknown_values_name_the_variable_and_the_accepted_apis() {
    let error = resolve_wgpu_backends(None, Some("glide"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("ENGINE_RENDER_BACKEND"), "{error}");
    assert!(
        error.contains("primary, vulkan, dx12, metal, gl or all"),
        "{error}"
    );
}
