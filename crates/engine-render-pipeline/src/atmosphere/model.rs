//! CPU model of the atmosphere medium, in `f64`.
//!
//! The same densities, geometry, step distribution and step counts as
//! `wgsl/atmosphere.wgsl`. It feeds the reference integrals of
//! [`super::reference`] (the oracle of the unit tests and the GPU readback
//! comparisons) and, once per frame and view, the attenuation of the direct sun
//! on surfaces ([`sunlight`]).
//!
//! Geometry. The planet is a sphere of radius `R` below the camera, world up is
//! `+Y`. A point on a ray `P(t) = P0 + t d` with `P0 = (0, R + a, 0)` has
//! `|P|^2 - R^2 = u(t) = a (2R + a) + 2 (R + a) d.y t + t^2`, and its altitude
//! is `h = u / (|P| + R)`: no `|P| - R` subtraction, so `f32` stays accurate at
//! planetary radii. Only the camera altitude `a` matters, so horizontal
//! position (and the large-world origin) never enters.

use super::AtmosphereSettings;
use std::f64::consts::PI;

/// View-ray integration steps for the sky pass.
pub const SKY_STEPS: u32 = 32;
/// View-ray integration steps for aerial perspective.
pub const AERIAL_STEPS: u32 = 16;
/// Steps of the optical depth toward the sun (each transmittance table texel).
pub const SUN_STEPS: u32 = 40;
/// Optical depth assigned to a ray blocked by the planet.
pub const BLOCKED_DEPTH: f64 = 1.0e6;
/// Width and height of the transmittance table (exit distance, altitude).
pub const TRANSMITTANCE_SIZE: [u32; 2] = [256, 64];
/// Width and height of the multiple-scattering table (sun cosine, altitude).
pub const MULTI_SCATTERING_SIZE: [u32; 2] = [32, 32];
/// Width and height of the sky-view table (azimuth, zenith angle).
pub const SKY_VIEW_SIZE: [u32; 2] = [192, 128];
/// The multiple-scattering table integrates the square of this many directions.
pub const MULTI_DIRECTIONS: u32 = 8;
/// Steps along each of those directions.
pub const MULTI_STEPS: u32 = 20;
/// Largest share of light scattered again that the infinite series sums; keeps
/// a dense medium without absorption finite.
pub const MAX_SCATTER_RATIO: f64 = 0.98;
/// Most directional lights that are suns: they scatter in the air and are
/// attenuated by it. Further ones only light surfaces, unattenuated.
pub const MAX_SUNS: usize = 4;
/// Largest radiance written (`Rgba16Float` holds 65504).
pub const MAX_RADIANCE: f64 = 60_000.0;
/// Fraction of the full disk's solid angle covered by the soft-limb coverage
/// `1 - smoothstep(0.8 r, r, angle)`: `0.64 + 2 * 0.2 * (0.8 * 0.5 + 0.2 * 0.15)`.
/// The disk radiance divides by it, so the disk carries the full sun irradiance.
pub const SUN_DISK_NORMALISATION: f64 = 0.812;

/// Smallest sun angular radius (radians) that draws a disk.
pub const MIN_SUN_RADIUS: f64 = 1.0e-6;

/// Linear RGB in `f64`.
pub type Rgb = [f64; 3];

/// The medium of one atmosphere in `f64`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Medium {
    /// Planet surface radius (metres).
    pub planet_radius: f64,
    /// Atmosphere thickness (metres).
    pub thickness: f64,
    /// Rayleigh scattering at the ground (1/m).
    pub rayleigh: Rgb,
    /// Rayleigh scale height (metres).
    pub rayleigh_height: f64,
    /// Mie scattering at the ground (1/m).
    pub mie_scattering: f64,
    /// Mie absorption at the ground (1/m).
    pub mie_absorption: f64,
    /// Mie scale height (metres).
    pub mie_height: f64,
    /// Mie phase asymmetry.
    pub mie_g: f64,
    /// Ozone absorption at the layer centre (1/m).
    pub ozone: Rgb,
    /// Altitude of the ozone layer's centre (metres).
    pub ozone_center: f64,
    /// Distance from the centre to zero ozone (metres).
    pub ozone_width: f64,
    /// Diffuse reflectance of the ground.
    pub ground_albedo: Rgb,
}

fn widen(v: [f32; 3]) -> Rgb {
    v.map(f64::from)
}

impl Medium {
    /// The medium of `settings`, widened to `f64`.
    pub fn new(settings: &AtmosphereSettings) -> Self {
        Self {
            planet_radius: f64::from(settings.planet_radius),
            thickness: settings.thickness(),
            rayleigh: widen(settings.rayleigh_scattering),
            rayleigh_height: f64::from(settings.rayleigh_scale_height),
            mie_scattering: f64::from(settings.mie_scattering),
            mie_absorption: f64::from(settings.mie_absorption),
            mie_height: f64::from(settings.mie_scale_height),
            mie_g: f64::from(settings.mie_anisotropy),
            ozone: widen(settings.ozone_absorption),
            ozone_center: f64::from(settings.ozone_center_height),
            ozone_width: f64::from(settings.ozone_width),
            ground_albedo: widen(settings.ground_albedo),
        }
    }

    /// Relative Rayleigh density at altitude `h`.
    pub fn rayleigh_density(&self, h: f64) -> f64 {
        (-h.max(0.0) / self.rayleigh_height).exp()
    }

    /// Relative Mie density at altitude `h`.
    pub fn mie_density(&self, h: f64) -> f64 {
        (-h.max(0.0) / self.mie_height).exp()
    }

    /// Relative ozone density at altitude `h`.
    pub fn ozone_density(&self, h: f64) -> f64 {
        (1.0 - (h.max(0.0) - self.ozone_center).abs() / self.ozone_width).max(0.0)
    }

    /// Extinction coefficient (1/m) at altitude `h`.
    pub fn extinction(&self, h: f64) -> Rgb {
        let (r, m, o) = (
            self.rayleigh_density(h),
            self.mie_density(h),
            self.ozone_density(h),
        );
        std::array::from_fn(|i| {
            self.rayleigh[i] * r
                + (self.mie_scattering + self.mie_absorption) * m
                + self.ozone[i] * o
        })
    }

    /// `|P| - R` from `u = |P|^2 - R^2` without cancellation.
    pub fn height(&self, u: f64) -> f64 {
        let r = self.planet_radius;
        u / ((r * r + u).max(0.0).sqrt() + r)
    }

    /// Distance from altitude `h >= 0` to its tangent horizon.
    pub fn horizon_distance(&self, h: f64) -> f64 {
        (h * (2.0 * self.planet_radius + h)).max(0.0).sqrt()
    }

    /// Distance from altitude `h` (inside the shell) to the top of the
    /// atmosphere along a ray whose `dot(P, dir)` is `p`.
    pub fn exit_distance(&self, h: f64, p: f64) -> f64 {
        let c = ((self.thickness - h) * (2.0 * self.planet_radius + self.thickness + h)).max(0.0);
        let root = (p * p + c).sqrt();
        if p > 0.0 { c / (p + root) } else { root - p }
    }

    /// Optical depth from altitude `h` (inside the shell) to the top of the
    /// atmosphere along `p`, ignoring the planet.
    pub fn optical_depth(&self, h: f64, p: f64) -> Rgb {
        let u = h * (2.0 * self.planet_radius + h);
        let exit = self.exit_distance(h, p);
        let mut depth = [0.0; 3];
        let mut previous = 0.0;
        for i in 1..=SUN_STEPS {
            let f = f64::from(i) / f64::from(SUN_STEPS);
            let edge = exit * f * f;
            let dt = edge - previous;
            let mid = previous + 0.5 * dt;
            previous = edge;
            let sample = self.extinction(self.height(u + 2.0 * p * mid + mid * mid));
            for k in 0..3 {
                depth[k] += sample[k] * dt;
            }
        }
        depth
    }
}

/// Rayleigh phase function for scattering cosine `mu`.
pub fn rayleigh_phase(mu: f64) -> f64 {
    3.0 / (16.0 * PI) * (1.0 + mu * mu)
}

/// Cornette-Shanks phase function; integrates to one over the sphere.
pub fn mie_phase(mu: f64, g: f64) -> f64 {
    let g2 = g * g;
    let denom = (1.0 + g2 - 2.0 * g * mu).max(1e-4).powf(1.5);
    3.0 / (8.0 * PI) * (1.0 - g2) * (1.0 + mu * mu) / ((2.0 + g2) * denom)
}

/// Dot product.
pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `v` scaled to unit length; a zero vector yields NaN.
pub fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = dot(v, v).sqrt();
    v.map(|c| c / length)
}

/// `(start, end, ground)` along a ray of vertical cosine `mu` from altitude
/// `a`: the atmosphere interval (empty when `end <= start`) and the distance
/// to the planet, if the ray hits it.
pub fn interval(m: &Medium, altitude: f64, mu: f64) -> (f64, f64, Option<f64>) {
    let (r, thick) = (m.planet_radius, m.thickness);
    let b = (r + altitude) * mu;
    let c_top = (thick - altitude) * (2.0 * r + thick + altitude);
    let disc = b * b + c_top;
    if disc < 0.0 {
        return (0.0, 0.0, None);
    }
    let root = disc.sqrt();
    let u0 = altitude * (2.0 * r + altitude);
    let disc_ground = b * b - u0;
    let ground = (b < 0.0 && disc_ground > 0.0).then(|| -b - disc_ground.sqrt());
    ((-b - root).max(0.0), -b + root, ground)
}

/// Optical depth from altitude `h` along the sun direction to the top of the
/// atmosphere. `ps` is `dot(P, sun)`. Blocked by the planet: [`BLOCKED_DEPTH`].
pub fn sun_depth(m: &Medium, h: f64, ps: f64) -> Rgb {
    let hc = h.clamp(0.0, m.thickness);
    if ps < 0.0 && ps * ps > hc * (2.0 * m.planet_radius + hc) {
        return [BLOCKED_DEPTH; 3];
    }
    m.optical_depth(hc, ps)
}

/// Fraction of the sun's direct light that reaches a surface at `altitude`
/// metres, per channel: the transmittance to space toward unit `sun`, times the
/// part of the sun's disk (angular radius `sun_radius` radians) above the
/// geometric horizon. A zero radius sets at once.
pub fn sunlight(m: &Medium, altitude: f64, sun: [f64; 3], sun_radius: f64) -> Rgb {
    let altitude = altitude.max(0.0);
    let r0 = m.planet_radius + altitude;
    let horizon = m.horizon_distance(altitude);
    let elevation = sun[1].clamp(-1.0, 1.0).asin() + horizon.atan2(m.planet_radius);
    let visible = if sun_radius > 0.0 {
        smoothstep(-sun_radius, sun_radius, elevation)
    } else if elevation >= 0.0 {
        1.0
    } else {
        0.0
    };
    if visible <= 0.0 {
        return [0.0; 3];
    }
    // The lowest ray considered grazes the planet.
    let mu = sun[1].clamp(-horizon / r0, 1.0);
    let (start, end, _) = interval(m, altitude, mu);
    if end <= start {
        return [visible; 3];
    }
    // Above the atmosphere the path starts where the ray enters the shell.
    let u = altitude * (2.0 * m.planet_radius + altitude) + 2.0 * r0 * mu * start + start * start;
    let h = m.height(u).clamp(0.0, m.thickness);
    m.optical_depth(h, r0 * mu + start)
        .map(|depth| (-depth).exp() * visible)
}

pub(super) fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Transmittance of the straight path `distance` metres long along `dir`,
/// integrated with `steps` equal segments (a finer, independent reference of
/// the optical depth than the renderer's quadratic steps).
pub fn path_transmittance(
    m: &Medium,
    altitude: f64,
    dir: [f64; 3],
    distance: f64,
    steps: u32,
) -> Rgb {
    let r0 = m.planet_radius + altitude;
    let u0 = altitude * (2.0 * m.planet_radius + altitude);
    let dt = distance / f64::from(steps);
    let mut depth = [0.0; 3];
    for i in 0..steps {
        let t = (f64::from(i) + 0.5) * dt;
        let h = m.height(u0 + 2.0 * r0 * dir[1] * t + t * t);
        let e = m.extinction(h);
        for k in 0..3 {
            depth[k] += e[k] * dt;
        }
    }
    depth.map(|d| (-d).exp())
}
