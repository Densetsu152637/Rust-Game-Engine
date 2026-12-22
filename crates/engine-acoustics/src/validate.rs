//! Validation of propagation settings and requests against section 5.3.

use crate::diffraction::DETOUR_RANGE_M;
use crate::direct::ListenerFrame;
use crate::engine::{GPU_MAX_RAYS, MAX_SUBMITTED_SOURCES, request_invalid};
use crate::image_source::MAX_ORDER;
use crate::trace_cpu::{BIN_RANGE_S, MAX_BOUNCES, MAX_HISTOGRAM_S};
use crate::{PropagationRequest, PropagationSettings, Result, math};
use engine_audio::acoustic::MAX_REFLECTION_TAPS;

/// Checks propagation settings against section 5.3.
///
/// # Errors
/// `acoustics.request.invalid` naming the first setting out of range.
pub fn validate_settings(s: &PropagationSettings) -> Result<()> {
    let finite_pos = |v: f32| v.is_finite() && v > 0.0;
    if s.occlusion_rays > 4096 {
        return Err(request_invalid("occlusion_rays must be at most 4096"));
    }
    if s.reflection_order > MAX_ORDER {
        return Err(request_invalid("reflection_order must be at most 3"));
    }
    if usize::from(s.max_reflections) > MAX_REFLECTION_TAPS {
        return Err(request_invalid(format!(
            "max_reflections must be at most {MAX_REFLECTION_TAPS}"
        )));
    }
    if s.reflection_order > 0 && s.er_rays == 0 {
        return Err(request_invalid("er_rays must be positive with reflections"));
    }
    if s.reverb_rays > GPU_MAX_RAYS {
        return Err(request_invalid("reverb_rays must be at most 1,048,576"));
    }
    if s.max_bounces > MAX_BOUNCES {
        return Err(request_invalid("max_bounces must be at most 256"));
    }
    if !(s.histogram_bin_s.is_finite()
        && s.histogram_bin_s >= BIN_RANGE_S.0
        && s.histogram_bin_s <= BIN_RANGE_S.1)
    {
        return Err(request_invalid("histogram_bin_s must be 0.0005-0.01"));
    }
    if !(s.histogram_length_s.is_finite()
        && s.histogram_length_s >= s.histogram_bin_s
        && s.histogram_length_s <= MAX_HISTOGRAM_S)
    {
        return Err(request_invalid("histogram_length_s must be one bin to 4 s"));
    }
    if !(s.late_start_s.is_finite()
        && s.late_start_s >= 0.0
        && s.late_start_s < s.histogram_length_s)
    {
        return Err(request_invalid(
            "late_start_s must be >= 0 and shorter than the histogram",
        ));
    }
    if !finite_pos(s.receiver_radius_m) || s.receiver_radius_m > 100.0 {
        return Err(request_invalid("receiver_radius_m must be in (0, 100]"));
    }
    if !(s.speed_of_sound.is_finite() && (300.0..=400.0).contains(&s.speed_of_sound)) {
        return Err(request_invalid("speed_of_sound must be 300-400 m/s"));
    }
    if !s.air_np_per_m.iter().all(|m| m.is_finite() && *m >= 0.0) {
        return Err(request_invalid("air_np_per_m must be finite and >= 0"));
    }
    if s.time_budget_us == 0 {
        return Err(request_invalid("time_budget_us must be positive"));
    }
    let (low, high) = DETOUR_RANGE_M;
    if !(s.diffraction_max_detour_m.is_finite()
        && (low..=high).contains(&s.diffraction_max_detour_m))
    {
        return Err(request_invalid(
            "diffraction_max_detour_m must be 0.1-100 m",
        ));
    }
    Ok(())
}

/// Checks a request: settings, listener pose and at most 256 unique sources with
/// finite positions, radius `0..=100` m and priority `>= 0`.
///
/// # Errors
/// `acoustics.request.invalid` for bad sources, a bad listener pose or bad settings.
pub fn validate_request(r: &PropagationRequest) -> Result<()> {
    validate_settings(&r.settings)?;
    ListenerFrame::new(&r.listener)?;
    if r.sources.len() > MAX_SUBMITTED_SOURCES {
        return Err(request_invalid("at most 256 sources per request"));
    }
    let mut ids: Vec<u64> = r.sources.iter().map(|s| s.id).collect();
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err(request_invalid("source ids must be unique"));
    }
    for s in &r.sources {
        if !math::finite3(s.position) {
            return Err(request_invalid("source positions must be finite"));
        }
        if !(s.radius_m.is_finite() && (0.0..=100.0).contains(&s.radius_m)) {
            return Err(request_invalid("source radius_m must be 0-100"));
        }
        if !(s.priority.is_finite() && s.priority >= 0.0) {
            return Err(request_invalid("source priority must be finite and >= 0"));
        }
        if s.voice.is_some_and(|v| v.get() != s.id) {
            return Err(request_invalid(
                "a voice source's id must equal voice.get()",
            ));
        }
    }
    Ok(())
}
