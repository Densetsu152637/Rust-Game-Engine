//! Request validation and the split of trace jobs into dispatches.

use crate::error;
use crate::kernel::{MAX_BOUNCES, MAX_GPU_RAYS, MAX_JOBS_PER_DISPATCH};
use engine_acoustics::{BackendError, EnergyJob, TraceSettings};

/// Rejects settings and jobs outside the documented limits (section 5.3).
pub(crate) fn validate_request(
    settings: &TraceSettings,
    jobs: &[EnergyJob],
) -> Result<(), BackendError> {
    let finite3 = |v: [f32; 3]| v.iter().all(|c| c.is_finite());
    if !(0.0005..=0.010).contains(&settings.bin_s) {
        return Err(error::invalid("histogram bin must be 0.5-10 ms"));
    }
    if settings.bins == 0 || settings.bins as f32 * settings.bin_s > 4.0 + 1e-4 {
        return Err(error::invalid(
            "histogram must have 1 or more bins and at most 4 s",
        ));
    }
    if !(settings.speed_of_sound.is_finite() && (300.0..=400.0).contains(&settings.speed_of_sound))
    {
        return Err(error::invalid("speed of sound must be 300-400 m/s"));
    }
    if settings
        .air_np_per_m
        .iter()
        .any(|a| !(a.is_finite() && *a >= 0.0))
    {
        return Err(error::invalid(
            "air absorption must be finite and non-negative",
        ));
    }
    for (i, job) in jobs.iter().enumerate() {
        if !(1..=MAX_GPU_RAYS).contains(&job.rays) {
            return Err(error::invalid(format!(
                "job {i}: rays must be 1-{MAX_GPU_RAYS}"
            )));
        }
        if job.max_bounces > MAX_BOUNCES {
            return Err(error::invalid(format!(
                "job {i}: bounces must be at most {MAX_BOUNCES}"
            )));
        }
        if !(finite3(job.emitter) && finite3(job.receiver)) {
            return Err(error::invalid(format!("job {i}: positions must be finite")));
        }
        if !(job.receiver_radius_m.is_finite() && job.receiver_radius_m > 0.0) {
            return Err(error::invalid(format!(
                "job {i}: receiver radius must be positive"
            )));
        }
    }
    Ok(())
}

/// Rays `first_ray .. first_ray + rays` of job `job`, traced in one dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub job: usize,
    pub first_ray: u32,
    pub rays: u32,
}

/// Estimated segments of one ray: the emission plus one per reflection.
pub(crate) fn ray_cost(job: &EnergyJob) -> u64 {
    u64::from(job.max_bounces) + 1
}

/// Splits `jobs` into dispatches of at most [`MAX_JOBS_PER_DISPATCH`] pieces and
/// at most `budget` estimated segments each (a single ray may exceed a budget
/// smaller than its cost). Pieces keep job order and ray order, so every ray is
/// traced exactly once.
pub(crate) fn plan_dispatches(jobs: &[EnergyJob], budget: u64) -> Vec<Vec<Piece>> {
    let budget = budget.max(1);
    let mut dispatches = Vec::new();
    let mut current: Vec<Piece> = Vec::new();
    let mut used = 0u64;
    for (job_index, job) in jobs.iter().enumerate() {
        let cost = ray_cost(job);
        let mut first = 0u32;
        while first < job.rays {
            if current.len() == MAX_JOBS_PER_DISPATCH
                || (!current.is_empty() && used + cost > budget)
            {
                dispatches.push(std::mem::take(&mut current));
                used = 0;
            }
            let fit = ((budget - used.min(budget)) / cost).max(1);
            let take = u64::from(job.rays - first).min(fit) as u32;
            current.push(Piece {
                job: job_index,
                first_ray: first,
                rays: take,
            });
            used += u64::from(take) * cost;
            first += take;
        }
    }
    if !current.is_empty() {
        dispatches.push(current);
    }
    dispatches
}
