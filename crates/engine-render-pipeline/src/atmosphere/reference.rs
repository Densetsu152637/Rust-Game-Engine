//! CPU reference of the rendered atmosphere.
//!
//! [`SkyModel`] holds `f64` twins of the two baked tables of
//! `wgsl/atmosphere_lut.wgsl`; [`sky_radiance`] and [`aerial`] integrate a ray
//! over them exactly as `wgsl/atmosphere_march.wgsl` does. The sky-view table has
//! no twin: the reference integrates every direction itself, so comparing it with
//! a rendered sky also measures that table's interpolation. Nothing in the
//! renderer calls this module.

use super::AtmosphereSettings;
use super::model::{
    AERIAL_STEPS, MAX_RADIANCE, MAX_SCATTER_RATIO, MIN_SUN_RADIUS, MULTI_DIRECTIONS,
    MULTI_SCATTERING_SIZE, MULTI_STEPS, Medium, Rgb, SKY_STEPS, SUN_DISK_NORMALISATION,
    TRANSMITTANCE_SIZE, dot, interval, mie_phase, rayleigh_phase, smoothstep,
};
use std::f64::consts::PI;

/// A medium with its transmittance and multiple-scattering tables.
///
/// Building one integrates both tables; share it between calls.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyModel {
    medium: Medium,
    transmittance: Vec<Rgb>,
    multi_scattering: Vec<Rgb>,
}

impl SkyModel {
    /// The tables of `settings`, which must be valid
    /// ([`AtmosphereSettings::validate`]).
    pub fn new(settings: &AtmosphereSettings) -> Self {
        let mut model = Self {
            medium: Medium::new(settings),
            transmittance: Vec::new(),
            multi_scattering: Vec::new(),
        };
        model.transmittance = table(TRANSMITTANCE_SIZE, |x, y| model.transmittance_texel(x, y));
        model.multi_scattering = table(MULTI_SCATTERING_SIZE, |x, y| model.multi_texel(x, y));
        model
    }

    /// The medium.
    pub fn medium(&self) -> &Medium {
        &self.medium
    }

    /// Texels of the transmittance table, row by row ([`TRANSMITTANCE_SIZE`]).
    pub fn transmittance_texels(&self) -> &[Rgb] {
        &self.transmittance
    }

    /// Texels of the multiple-scattering table, row by row
    /// ([`MULTI_SCATTERING_SIZE`]).
    pub fn multi_scattering_texels(&self) -> &[Rgb] {
        &self.multi_scattering
    }

    /// Transmittance from altitude `h` to space along a ray whose
    /// `dot(P, dir)` is `p`, read from the table. The planet is ignored: a ray
    /// below the horizon reads the horizon ray.
    pub fn transmittance(&self, h: f64, p: f64) -> Rgb {
        let m = &self.medium;
        let h = h.clamp(0.0, m.thickness);
        let horizon = m.horizon_distance(h);
        let (nearest, range) = exit_range(m, h, horizon);
        let x = (m.exit_distance(h, p.max(-horizon)) - nearest) / range;
        let y = horizon / m.horizon_distance(m.thickness);
        sample(&self.transmittance, TRANSMITTANCE_SIZE, x, y)
    }

    /// [`Self::transmittance`] toward the sun; zero where the planet blocks it.
    pub fn sun_transmittance(&self, h: f64, ps: f64) -> Rgb {
        let m = &self.medium;
        let h = h.clamp(0.0, m.thickness);
        if ps < 0.0 && ps * ps > h * (2.0 * m.planet_radius + h) {
            return [0.0; 3];
        }
        self.transmittance(h, ps)
    }

    /// Multiply scattered radiance per unit sun irradiance and unit scattering
    /// coefficient, at altitude `h` with vertical sun cosine `sun_mu`.
    pub fn multi_scattering(&self, h: f64, sun_mu: f64) -> Rgb {
        let m = &self.medium;
        let mu = sun_mu.clamp(-1.0, 1.0);
        let x = 0.5 + 0.5 * mu.signum() * mu.abs().sqrt();
        let y = m.horizon_distance(h.clamp(0.0, m.thickness)) / m.horizon_distance(m.thickness);
        sample(&self.multi_scattering, MULTI_SCATTERING_SIZE, x, y)
    }

    fn transmittance_texel(&self, x: f64, y: f64) -> Rgb {
        let m = &self.medium;
        let horizon = y * m.horizon_distance(m.thickness);
        let h = m.height(horizon * horizon).min(m.thickness);
        let (nearest, range) = exit_range(m, h, horizon);
        let exit = nearest + x * range;
        let r = m.planet_radius + h;
        // The ray leaving after `exit` metres; straight up at the very top.
        let p = if exit > 1.0e-3 {
            let c = ((m.thickness - h) * (2.0 * m.planet_radius + m.thickness + h)).max(0.0);
            ((c - exit * exit) / (2.0 * exit)).clamp(-horizon, r)
        } else {
            r
        };
        m.optical_depth(h, p).map(|depth| (-depth).exp())
    }

    /// Second-order light from every direction, times the series of the higher
    /// orders (Hillaire 2020).
    fn multi_texel(&self, x: f64, y: f64) -> Rgb {
        let m = &self.medium;
        let s = 2.0 * x - 1.0;
        let sun_mu = s * s.abs();
        let sun_sine = (1.0 - sun_mu * sun_mu).max(0.0).sqrt();
        let horizon = y * m.horizon_distance(m.thickness);
        let altitude = m.height(horizon * horizon).min(m.thickness);
        let (mut second, mut ratio) = ([0.0; 3], [0.0; 3]);
        let n = f64::from(MULTI_DIRECTIONS);
        for i in 0..MULTI_DIRECTIONS {
            let mu = 1.0 - 2.0 * (f64::from(i) + 0.5) / n;
            let sine = (1.0 - mu * mu).max(0.0).sqrt();
            for j in 0..MULTI_DIRECTIONS {
                let phi = 2.0 * PI * (f64::from(j) + 0.5) / n;
                let ds = mu * sun_mu + sine * sun_sine * phi.cos();
                let (light, again) = self.gather(altitude, mu, sun_mu, ds);
                for k in 0..3 {
                    second[k] += light[k];
                    ratio[k] += again[k];
                }
            }
        }
        let share = 1.0 / (n * n);
        std::array::from_fn(|k| {
            second[k] * share / (1.0 - (ratio[k] * share).min(MAX_SCATTER_RATIO))
        })
    }

    /// One direction's isotropically scattered sunlight, ground bounce
    /// included, and the share of light scattered again along it.
    fn gather(&self, altitude: f64, mu: f64, sun_mu: f64, ds: f64) -> (Rgb, Rgb) {
        let m = &self.medium;
        let (mut second, mut ratio) = ([0.0; 3], [0.0; 3]);
        let r0 = m.planet_radius + altitude;
        let u0 = altitude * (2.0 * m.planet_radius + altitude);
        let (_, end, ground) = interval(m, altitude, mu);
        let stop = ground.map_or(end, |g| g.min(end));
        let mut transmittance = [1.0; 3];
        for (t, dt) in quadratic_steps(0.0, stop, MULTI_STEPS) {
            let h = m.height(u0 + 2.0 * r0 * mu * t + t * t).max(0.0);
            let sun = self.sun_transmittance(h, r0 * sun_mu + t * ds);
            let (rd, md) = (m.rayleigh_density(h), m.mie_density(h));
            let extinction = m.extinction(h);
            for k in 0..3 {
                let scattering = m.rayleigh[k] * rd + m.mie_scattering * md;
                let weight = transmittance[k] * scattering * step_integral(extinction[k], dt);
                ratio[k] += weight;
                second[k] += weight * sun[k] / (4.0 * PI);
                transmittance[k] *= (-extinction[k] * dt).exp();
            }
        }
        if ground.is_some() {
            let ps = r0 * sun_mu + stop * ds;
            let lit = self.sun_transmittance(0.0, ps);
            let cosine = (ps / m.planet_radius).max(0.0);
            for k in 0..3 {
                second[k] += transmittance[k] * m.ground_albedo[k] / PI * cosine * lit[k];
            }
        }
        (second, ratio)
    }
}

/// Every texel of a table: `texel` gets its position, 0 to 1 from the first to
/// the last texel centre of each axis.
fn table([width, height]: [u32; 2], texel: impl Fn(f64, f64) -> Rgb) -> Vec<Rgb> {
    let position = |i: u32, n: u32| f64::from(i) / f64::from(n - 1);
    (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| texel(position(x, width), position(y, height)))
        .collect()
}

/// Bilinear sample at a position in the [`table`] convention, clamped.
fn sample(texels: &[Rgb], [width, height]: [u32; 2], x: f64, y: f64) -> Rgb {
    let cell = |v: f64, n: u32| {
        let scaled = v.clamp(0.0, 1.0) * f64::from(n - 1);
        let first = (scaled as usize).min(n as usize - 2);
        (first, scaled - first as f64)
    };
    let ((ix, fx), (iy, fy)) = (cell(x, width), cell(y, height));
    let at = |dx: usize, dy: usize| texels[(iy + dy) * width as usize + ix + dx];
    let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
    std::array::from_fn(|k| {
        (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy
    })
}

/// Smallest exit distance from altitude `h` and how much longer the horizon
/// ray's is (positive for any valid shell).
fn exit_range(m: &Medium, h: f64, horizon: f64) -> (f64, f64) {
    let shell = m.horizon_distance(m.thickness);
    let excess = 2.0 * m.planet_radius * m.thickness / (shell + m.thickness);
    (m.thickness - h, horizon + h + excess)
}

/// `(midpoint, length)` of steps whose edges are spaced quadratically.
fn quadratic_steps(t0: f64, t1: f64, steps: u32) -> impl Iterator<Item = (f64, f64)> {
    let edge = move |i: u32| t0 + (t1 - t0) * (f64::from(i) / f64::from(steps)).powi(2);
    (1..=steps).map(move |i| {
        let dt = edge(i) - edge(i - 1);
        (edge(i - 1) + 0.5 * dt, dt)
    })
}

/// Integral of `exp(-extinction t)` over a step of length `dt`.
fn step_integral(extinction: f64, dt: f64) -> f64 {
    if extinction > 1.0e-30 {
        -(-extinction * dt).exp_m1() / extinction
    } else {
        dt
    }
}

/// Scattered radiance (all orders) and transmittance along `dir` between `t0`
/// and `t1`.
fn march(
    model: &SkyModel,
    altitude: f64,
    dir: [f64; 3],
    sun: [f64; 3],
    irradiance: Rgb,
    (t0, t1): (f64, f64),
    steps: u32,
) -> (Rgb, Rgb) {
    let m = &model.medium;
    let r0 = m.planet_radius + altitude;
    let u0 = altitude * (2.0 * m.planet_radius + altitude);
    let ds = dot(dir, sun);
    let (phase_r, phase_m) = (rayleigh_phase(ds), mie_phase(ds, m.mie_g));
    let mut inscatter = [0.0; 3];
    let mut transmittance = [1.0; 3];
    for (t, dt) in quadratic_steps(t0, t1, steps) {
        let h = m.height(u0 + 2.0 * r0 * dir[1] * t + t * t).max(0.0);
        let ps = r0 * sun[1] + t * ds;
        let direct = model.sun_transmittance(h, ps);
        let multiple = model.multi_scattering(h, ps / (m.planet_radius + h));
        let (rd, md) = (m.rayleigh_density(h), m.mie_density(h));
        let extinction = m.extinction(h);
        for k in 0..3 {
            let (rayleigh, mie) = (m.rayleigh[k] * rd, m.mie_scattering * md);
            let source =
                (rayleigh * phase_r + mie * phase_m) * direct[k] + (rayleigh + mie) * multiple[k];
            inscatter[k] +=
                transmittance[k] * source * irradiance[k] * step_integral(extinction[k], dt);
            transmittance[k] *= (-extinction[k] * dt).exp();
        }
    }
    (inscatter, transmittance)
}

/// Sky radiance along `dir` (unit, world space) with the sun at unit `sun`
/// (toward the light) and `irradiance` above the atmosphere in shading units,
/// for a camera at `altitude` metres. `sun_radius` is the sun's angular radius
/// (radians).
pub fn sky_radiance(
    model: &SkyModel,
    altitude: f64,
    dir: [f64; 3],
    sun: [f64; 3],
    irradiance: Rgb,
    sun_radius: f64,
) -> Rgb {
    let m = &model.medium;
    let (start, end, ground) = interval(m, altitude, dir[1]);
    let mut radiance = [0.0; 3];
    let mut transmittance = [1.0; 3];
    if end > start {
        let stop = ground.map_or(end, |g| g.min(end));
        (radiance, transmittance) = march(
            model,
            altitude,
            dir,
            sun,
            irradiance,
            (start, stop),
            SKY_STEPS,
        );
        if let Some(distance) = ground {
            let ps = (m.planet_radius + altitude) * sun[1] + distance * dot(dir, sun);
            let cosine = (ps / m.planet_radius).max(0.0);
            let lit = model.sun_transmittance(0.0, ps);
            for k in 0..3 {
                radiance[k] +=
                    transmittance[k] * m.ground_albedo[k] / PI * irradiance[k] * cosine * lit[k];
            }
        }
    }
    if ground.is_none() && sun_radius > MIN_SUN_RADIUS {
        let cross = [
            dir[1] * sun[2] - dir[2] * sun[1],
            dir[2] * sun[0] - dir[0] * sun[2],
            dir[0] * sun[1] - dir[1] * sun[0],
        ];
        let angle = dot(cross, cross).sqrt().atan2(dot(dir, sun));
        let coverage = 1.0 - smoothstep(0.8 * sun_radius, sun_radius, angle);
        let solid = 4.0 * PI * (0.5 * sun_radius).sin().powi(2);
        for k in 0..3 {
            radiance[k] +=
                coverage * transmittance[k] * irradiance[k] / (solid * SUN_DISK_NORMALISATION);
        }
    }
    radiance.map(|v| v.clamp(0.0, MAX_RADIANCE))
}

/// In-scattered radiance and transmittance toward geometry `distance` metres
/// along `dir` (already multiplied by the aerial-perspective scale).
pub fn aerial(
    model: &SkyModel,
    altitude: f64,
    dir: [f64; 3],
    sun: [f64; 3],
    irradiance: Rgb,
    distance: f64,
) -> (Rgb, Rgb) {
    let (start, end, ground) = interval(&model.medium, altitude, dir[1]);
    let stop = ground.map_or(end, |g| g.min(end)).min(distance);
    if stop <= start {
        return ([0.0; 3], [1.0; 3]);
    }
    march(
        model,
        altitude,
        dir,
        sun,
        irradiance,
        (start, stop),
        AERIAL_STEPS,
    )
}

#[cfg(test)]
mod tests;
