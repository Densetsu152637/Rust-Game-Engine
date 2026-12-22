//! CPU reference of the cloud model.
//!
//! The same medium as `wgsl/clouds_medium.wgsl` and `wgsl/clouds.wgsl`, in `f64`, with the same noise
//! lattice, height profile, coverage remap, step layout, light march and
//! source term. It is the oracle of the unit tests and the GPU readback
//! comparisons; nothing in the renderer calls it per frame.
//!
//! Medium. Heights `y` are measured from the base altitude and
//! `h = y / thickness` is the height fraction. The extinction at a point is
//!
//! ```text
//! sigma_t = density * erode(remap(mix(1, fbm(c'), amount), coverage)) * profile(h)
//! remap(n, k) = clamp((n - (1 - k)) / k, 0, 1)
//! profile(h)  = smoothstep(0, 0.1, h) * (1 - smoothstep(0.6, 1, h))
//! ```
//!
//! where `c` is the point in wrapped noise space, `c'` the same point shifted by
//! [`curl`](super::curl) and `fbm` the normalised
//! sum of up to [`MAX_OCTAVES`] octaves of fog's value noise. A
//! [`CloudWeather`](super::CloudWeather) replaces the coverage, scales the density and
//! divides `h` by the local height of the tops. Without curl, erosion and weather
//! `c' = c` and `erode` changes nothing. The profile
//! integrates to [`PROFILE_INTEGRAL`] `= 0.75` over the layer, so a constant
//! noise field (`amount = 0`) gives the closed form [`slab_transmittance`].
//!
//! Lighting. Each primary sample sees the sun through `light_steps` midpoint
//! segments of `light_distance` toward it (optical depth `tau`), and scatters
//! `albedo * (E * visibility * sum_k a^k P(mu, c^k) exp(-b^k tau) + ambient)`
//! per unit extinction with `P` a dual-lobe Cornette-Shanks phase. The sum over
//! `k < 3` with `a = b = c = 1/2` is the Wrenninge multiple-scattering
//! approximation (only `k = 0` is single scattering). The source is constant
//! over a step, so the step contributes `T * source * (1 - exp(-sigma dt))`.
//!
//! Shape. [`Shell`] is the layer around the planet, or a flat slab without one.
//! It decides the height of a point above the base, where a ray crosses the layer
//! and how high the sun stands there; [`CloudFrame::sun_share`] is the part of the
//! sunlight that gets there past the planet and through the air. [`sun_depth`]
//! integrates the clouds between a point and the sun, the oracle of the shadow map.

use super::weather::LocalWeather;
use super::{CloudFrame, CloudSettings, SUN_RADIUS, curl, erode};
use crate::atmosphere::{MAX_RADIANCE, dot, mie_phase, sunlight};
pub use crate::fog::{NOISE_PERIOD, noise_origin, value_noise};

/// Most noise octaves.
pub const MAX_OCTAVES: u32 = 4;
/// Integral of the height profile over `h` in `0..=1`.
pub const PROFILE_INTEGRAL: f64 = 0.75;
/// The march stops when the transmittance falls below this.
pub const CUTOFF_TRANSMITTANCE: f64 = 0.01;
/// Asymmetry of the backward phase lobe.
pub const BACK_ANISOTROPY: f64 = -0.3;
/// Weight of the backward lobe in the dual-lobe phase.
pub const BACK_WEIGHT: f64 = 0.3;
/// Multiple-scattering octaves when enabled (one is single scattering).
pub const MS_OCTAVES: u32 = 3;
/// Multiple scattering: per-octave factor of the amplitude, the light-march
/// optical depth and the phase asymmetry.
pub const MS_FACTOR: f64 = 0.5;
/// Ambient light at the layer base relative to the top.
pub const AMBIENT_BASE: f64 = 0.5;
/// Directions flatter than this never leave the layer's horizontal plane.
pub const FLAT_DIRECTION: f64 = 1.0e-5;
/// Height fraction over which the profile rises from the base.
pub const PROFILE_RISE: f64 = 0.1;
/// Height fraction where the profile starts to fall toward the top.
pub const PROFILE_FALL: f64 = 0.6;
/// Sun elevation (direction `y`) over which the sun fades in above the horizon
/// plane of a flat layer without an atmosphere, and over which every layer's
/// shadow fades in.
pub const SUN_HORIZON: f64 = 0.05;

pub(super) fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Vertical density profile at height fraction `h`: zero outside `0..1`.
pub fn profile(h: f64) -> f64 {
    smoothstep(0.0, PROFILE_RISE, h) * (1.0 - smoothstep(PROFILE_FALL, 1.0, h))
}

/// Transmittance through a layer of constant noise field (`amount = 0`,
/// coverage above zero) along a ray with vertical cosine `dy`, for a ray that
/// crosses the whole layer: `exp(-density * thickness * 0.75 / |dy|)`.
pub fn slab_transmittance(density: f64, thickness: f64, dy: f64) -> f64 {
    (-density * thickness * PROFILE_INTEGRAL / dy.abs()).exp()
}

/// Normalised fractal noise in `0..=1` at lattice coordinates `c`.
pub fn fbm(c: [f64; 3], octaves: u32, seed: u32) -> f64 {
    let (mut sum, mut norm, mut amplitude, mut frequency) = (0.0, 0.0, 1.0, 1.0);
    for i in 0..octaves.clamp(1, MAX_OCTAVES) {
        sum += amplitude * value_noise(c.map(|v| v * frequency), seed.wrapping_add(i));
        norm += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    sum / norm
}

/// Coverage remap of a noise value: `0` below `1 - coverage`, rising to `1`.
pub fn remap(n: f64, coverage: f64) -> f64 {
    ((n - (1.0 - coverage)) / coverage.max(1.0e-3)).clamp(0.0, 1.0)
}

/// Extinction (1/m) at noise-space point `c` and height `y` metres above the
/// base.
pub fn extinction(settings: &CloudSettings, c: [f64; 3], y: f64) -> f64 {
    let h = y / settings.thickness();
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    let coverage = f64::from(settings.coverage);
    let local = settings.weather.map_or(
        LocalWeather {
            coverage,
            density: 1.0,
            top: 1.0,
        },
        |weather| weather.local(c, settings.noise_scale, coverage),
    );
    if h >= local.top {
        return 0.0;
    }
    let mut at = c;
    if settings.curl > 0.0 {
        let shift = curl(c, settings.noise_seed);
        at = std::array::from_fn(|k| c[k] + f64::from(settings.curl) * shift[k]);
    }
    let amount = f64::from(settings.noise_amount);
    let n = if amount > 0.0 {
        1.0 + amount * (fbm(at, settings.noise_octaves, settings.noise_seed) - 1.0)
    } else {
        1.0
    };
    let mut shaped = remap(n, local.coverage);
    if settings.erosion > 0.0 && shaped > 0.0 {
        shaped = erode(shaped, at, f64::from(settings.erosion), settings.noise_seed);
    }
    f64::from(settings.density) * local.density * shaped * profile(h / local.top)
}

/// Dual-lobe Cornette-Shanks phase: the forward lobe `g * scale` and the
/// backward lobe `BACK_ANISOTROPY * scale`, weighted `1 - w` and `w`.
pub fn phase(mu: f64, g: f64, scale: f64) -> f64 {
    (1.0 - BACK_WEIGHT) * mie_phase(mu, g * scale)
        + BACK_WEIGHT * mie_phase(mu, BACK_ANISOTROPY * scale)
}

/// Entry and exit distance of a ray from `h0` metres above the base with
/// vertical cosine `dy` through a layer `thickness` metres thick, bounded by
/// `limit`. `None` when the ray misses the layer or the limit comes first.
pub fn layer_interval(h0: f64, dy: f64, thickness: f64, limit: f64) -> Option<(f64, f64)> {
    let (t0, t1) = if dy.abs() < FLAT_DIRECTION {
        if !(0.0..=thickness).contains(&h0) {
            return None;
        }
        (0.0, limit)
    } else {
        let (a, b) = (-h0 / dy, (thickness - h0) / dy);
        (a.min(b).max(0.0), a.max(b).min(limit))
    };
    (t1 > t0).then_some((t0, t1))
}

/// The space of a cloud layer: between two spheres around the planet's centre,
/// which lies straight below the camera, or a flat slab when `radius` is zero.
/// Heights are metres above the base of the layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shell {
    /// Radius of the base of the layer; zero is flat.
    pub radius: f64,
    /// Radius of the planet. Only used while `radius` is above zero.
    pub planet: f64,
    /// Altitude of the base of the layer above the planet.
    pub base: f64,
    /// Thickness of the layer.
    pub thickness: f64,
}

/// Larger root of `t^2 + 2 b t + c = 0`: where a ray leaves a sphere.
fn far_root(b: f64, c: f64) -> f64 {
    (b * b - c).max(0.0).sqrt() - b
}

/// Smaller root for a ray that enters a sphere from outside (`b < 0 < c`).
fn near_root(b: f64, c: f64) -> f64 {
    c / ((b * b - c).max(0.0).sqrt() - b)
}

impl Shell {
    /// Height `t` metres along a ray that starts at height `y0` with vertical
    /// cosine `mu`.
    pub fn height(&self, y0: f64, mu: f64, t: f64) -> f64 {
        let r = self.radius;
        if r <= 0.0 {
            return y0 + mu * t;
        }
        self.above(y0 * (2.0 * r + y0) + t * (2.0 * (r + y0) * mu + t))
    }

    /// `|P| - radius` from `u = |P|^2 - radius^2`.
    fn above(&self, u: f64) -> f64 {
        let r = self.radius;
        u / ((r * r + u).max(0.0).sqrt() + r)
    }

    /// Entry and exit distance through the layer of a ray from height `h0` with
    /// vertical cosine `mu`, bounded by `limit` and by the planet; `None` when the
    /// ray misses it. A ray that leaves through the base and comes back without
    /// meeting the planet keeps the hollow in between.
    pub fn interval(&self, h0: f64, mu: f64, limit: f64) -> Option<(f64, f64)> {
        let (r, thickness) = (self.radius, self.thickness);
        if r <= 0.0 {
            return layer_interval(h0, mu, thickness, limit);
        }
        let b = (r + h0) * mu;
        let altitude = h0 + self.base;
        // |P|^2 - radius^2 of the start, for the top, the base and the planet.
        let top = (h0 - thickness) * (2.0 * r + h0 + thickness);
        let base = h0 * (2.0 * r + h0);
        let ground = altitude * (2.0 * self.planet + altitude);
        if b * b <= top || (top > 0.0 && b >= 0.0) {
            return None;
        }
        // From below the surface every downward ray is blocked.
        let mut blocked = altitude <= 0.0 && b < 0.0;
        if blocked && h0 < 0.0 {
            return None;
        }
        let mut reach = limit;
        if altitude > 0.0 && b < 0.0 && b * b > ground {
            blocked = true;
            reach = reach.min(near_root(b, ground));
        }
        let start = if top > 0.0 {
            near_root(b, top)
        } else if h0 < 0.0 {
            far_root(b, base)
        } else {
            0.0
        };
        let end = if blocked && h0 >= 0.0 && b * b > base {
            near_root(b, base)
        } else {
            far_root(b, top)
        }
        .min(reach);
        (end > start).then_some((start, end))
    }

    /// Vertical cosine of `toward` at the point `t` metres along the ray `dir`
    /// from height `h0`, where the height is `y`.
    fn cosine(&self, h0: f64, dir: [f64; 3], toward: [f64; 3], t: f64, y: f64) -> f64 {
        if self.radius <= 0.0 {
            return toward[1];
        }
        let up = (self.radius + h0) * toward[1] + t * dot(dir, toward);
        (up / (self.radius + y)).clamp(-1.0, 1.0)
    }
}

impl CloudFrame {
    /// Share of the sun's light that reaches height `y` above the base, where the
    /// direction toward it has vertical cosine `mu`: the part of its disk above
    /// the planet, times the transmittance of the air with an atmosphere. A flat
    /// layer without an atmosphere fades the sun out over [`SUN_HORIZON`].
    pub fn sun_share(&self, y: f64, mu: f64) -> [f64; 3] {
        let shell = self.shell();
        let altitude = (y + shell.base).max(0.0);
        if let Some(atmosphere) = &self.atmosphere {
            let radius = 0.5 * f64::from(atmosphere.settings.sun_angular_diameter);
            // Only the vertical cosine of the direction matters.
            return sunlight(&atmosphere.medium(), altitude, [0.0, mu, 0.0], radius);
        }
        if shell.radius <= 0.0 {
            return [smoothstep(0.0, SUN_HORIZON, mu); 3];
        }
        let horizon = (altitude * (2.0 * shell.planet + altitude)).sqrt();
        let elevation = mu.clamp(-1.0, 1.0).asin() + horizon.atan2(shell.planet);
        [smoothstep(-SUN_RADIUS, SUN_RADIUS, elevation); 3]
    }
}

/// Result of one view-ray march.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudMarch {
    /// Fraction of the background light that survives the clouds.
    pub transmittance: f64,
    /// Radiance scattered toward the camera.
    pub inscatter: [f64; 3],
    /// Distance at which the ray enters the layer (zero when none).
    pub entry: f64,
}

impl CloudMarch {
    const NONE: Self = Self {
        transmittance: 1.0,
        inscatter: [0.0; 3],
        entry: 0.0,
    };
}

/// Optical depth of a flat layer from noise-space point `c` at height `y` over
/// `light_distance` toward the sun.
pub fn light_depth(settings: &CloudSettings, c: [f64; 3], y: f64, toward: [f64; 3]) -> f64 {
    shell_light_depth(settings, &flat(settings), c, y, (toward, toward[1]))
}

/// The slab of `settings`, for the functions that take no frame.
fn flat(settings: &CloudSettings) -> Shell {
    Shell {
        radius: 0.0,
        planet: 0.0,
        base: 0.0,
        thickness: settings.thickness(),
    }
}

/// [`light_depth`] in `shell`, where `toward` has vertical cosine `mu`.
fn shell_light_depth(
    settings: &CloudSettings,
    shell: &Shell,
    c: [f64; 3],
    y: f64,
    (toward, mu): ([f64; 3], f64),
) -> f64 {
    let frequency = 1.0 / f64::from(settings.noise_scale);
    let steps = settings.light_steps;
    let dl = f64::from(settings.light_distance) / f64::from(steps);
    (0..steps)
        .map(|j| {
            let d = (f64::from(j) + 0.5) * dl;
            let p = std::array::from_fn(|k| c[k] + toward[k] * d * frequency);
            extinction(settings, p, shell.height(y, mu, d)) * dl
        })
        .sum()
}

/// Optical depth of the clouds between the sun and the point `offset` metres from
/// the camera, in `steps` equal steps. `toward` is the unit direction to the sun.
pub fn sun_depth(frame: &CloudFrame, offset: [f64; 3], toward: [f64; 3], steps: u32) -> f64 {
    let s = &frame.settings;
    let shell = frame.shell();
    let h0 = frame.camera_height();
    let (y0, mu) = if shell.radius > 0.0 {
        let r = shell.radius + h0;
        let u = h0 * (2.0 * shell.radius + h0) + 2.0 * r * offset[1] + dot(offset, offset);
        let y0 = shell.above(u);
        let up = r * toward[1] + dot(offset, toward);
        (y0, up / (shell.radius + y0))
    } else {
        (h0 + offset[1], toward[1])
    };
    // Farther than any layer the sun reaches; only bounds a level ray.
    let Some((start, end)) = shell.interval(y0, mu, 1.0e7) else {
        return 0.0;
    };
    let origin = frame.noise_origin();
    let frequency = 1.0 / f64::from(s.noise_scale);
    let dt = (end - start) / f64::from(steps);
    (0..steps)
        .map(|i| {
            let t = start + (f64::from(i) + 0.5) * dt;
            let c = std::array::from_fn(|k| origin[k] + (offset[k] + toward[k] * t) * frequency);
            extinction(s, c, shell.height(y0, mu, t)) * dt
        })
        .sum()
}

/// Share of the direct sunlight that the clouds let through to the point `offset`
/// metres from the camera, as surfaces and fog see it inside the shadow map:
/// `1 - strength * (1 - exp(-depth))`, with the strength fading out over
/// [`SUN_HORIZON`] above the horizon plane.
pub fn sun_visibility(frame: &CloudFrame, offset: [f64; 3], toward: [f64; 3], steps: u32) -> f64 {
    let strength =
        f64::from(frame.settings.shadow_strength) * smoothstep(0.0, SUN_HORIZON, toward[1]);
    if strength <= 0.0 {
        return 1.0;
    }
    1.0 - strength * (1.0 - (-sun_depth(frame, offset, toward, steps)).exp())
}

/// The sun at a sample.
struct SampleSun {
    /// Direction toward it and its vertical cosine there.
    toward: ([f64; 3], f64),
    /// Irradiance before `share`.
    irradiance: [f64; 3],
    /// Share of it that reaches the sample.
    share: [f64; 3],
}

/// Light scattered at a sample of a flat layer per unit extinction: the sun
/// (phase, light march, multiple scattering) plus the ambient term, times the
/// albedo.
pub fn source(
    settings: &CloudSettings,
    c: [f64; 3],
    y: f64,
    dir: [f64; 3],
    sun: Option<([f64; 3], [f64; 3])>,
    ambient: [f64; 3],
) -> [f64; 3] {
    let sun = sun.map(|(toward, irradiance)| SampleSun {
        toward: (toward, toward[1]),
        irradiance,
        share: [smoothstep(0.0, SUN_HORIZON, toward[1]); 3],
    });
    shell_source(settings, &flat(settings), (c, y), dir, sun, ambient)
}

/// [`source`] in `shell`.
fn shell_source(
    settings: &CloudSettings,
    shell: &Shell,
    (c, y): ([f64; 3], f64),
    dir: [f64; 3],
    sun: Option<SampleSun>,
    ambient: [f64; 3],
) -> [f64; 3] {
    let h = y / settings.thickness();
    let mut radiance: [f64; 3] = ambient.map(|a| {
        a * f64::from(settings.ambient_intensity) * (AMBIENT_BASE + (1.0 - AMBIENT_BASE) * h)
    });
    if let Some(sun) = sun.filter(|sun| sun.share.iter().any(|share| *share > 0.0)) {
        let tau = shell_light_depth(settings, shell, c, y, sun.toward);
        let mu = dot(dir, sun.toward.0);
        let octaves = if settings.multiple_scattering {
            MS_OCTAVES
        } else {
            1
        };
        let g = f64::from(settings.anisotropy);
        let (mut amplitude, mut attenuation, mut scale) = (1.0, 1.0, 1.0);
        let mut sun_term = 0.0;
        for _ in 0..octaves {
            sun_term += amplitude * phase(mu, g, scale) * (-tau * attenuation).exp();
            amplitude *= MS_FACTOR;
            attenuation *= MS_FACTOR;
            scale *= MS_FACTOR;
        }
        let k = sun_term * f64::from(settings.sun_intensity);
        for (sum, (irradiance, share)) in radiance
            .iter_mut()
            .zip(sun.irradiance.iter().zip(&sun.share))
        {
            *sum += irradiance * share * k;
        }
    }
    std::array::from_fn(|k| (f64::from(settings.albedo[k]) * radiance[k]).min(MAX_RADIANCE))
}

/// March the view ray `dir` through the layer, limited by the geometry at
/// `scene_distance` (`None`: sky), the maximum distance and the planet. `sun` is
/// the direction toward the sun and its irradiance: above the air for a frame with
/// an atmosphere ([`CloudFrame::sun_share`]).
pub fn march(
    frame: &CloudFrame,
    dir: [f64; 3],
    scene_distance: Option<f64>,
    sun: Option<([f64; 3], [f64; 3])>,
    ambient: [f64; 3],
) -> CloudMarch {
    let s = &frame.settings;
    let maximum = f64::from(s.max_distance);
    let limit = scene_distance.map_or(maximum, |d| d.min(maximum));
    let h0 = frame.camera_height();
    let shell = frame.shell();
    let Some((t0, t1)) = shell.interval(h0, dir[1], limit) else {
        return CloudMarch::NONE;
    };
    let origin = frame.noise_origin();
    let frequency = 1.0 / f64::from(s.noise_scale);
    let steps = s.primary_steps;
    let dt = (t1 - t0) / f64::from(steps);
    let mut transmittance = 1.0;
    let mut inscatter = [0.0; 3];
    for i in 0..steps {
        let t = t0 + (f64::from(i) + 0.5) * dt;
        let c: [f64; 3] = std::array::from_fn(|k| origin[k] + dir[k] * t * frequency);
        let y = shell.height(h0, dir[1], t);
        let sigma = extinction(s, c, y);
        if sigma <= 0.0 {
            continue;
        }
        let sun = sun.map(|(toward, irradiance)| {
            let cosine = shell.cosine(h0, dir, toward, t, y);
            SampleSun {
                toward: (toward, cosine),
                irradiance,
                share: frame.sun_share(y, cosine),
            }
        });
        let light = shell_source(s, &shell, (c, y), dir, sun, ambient);
        let step = (-sigma * dt).exp();
        for k in 0..3 {
            inscatter[k] += transmittance * light[k] * (1.0 - step);
        }
        transmittance *= step;
        if transmittance < CUTOFF_TRANSMITTANCE {
            break;
        }
    }
    CloudMarch {
        transmittance,
        inscatter,
        entry: t0,
    }
}

/// Opacity factor of the horizon fade at entry distance `entry`.
pub fn fade(settings: &CloudSettings, entry: f64) -> f64 {
    if settings.fade_distance > 0.0 {
        (-entry / f64::from(settings.fade_distance)).exp()
    } else {
        1.0
    }
}

/// A pixel with the clouds composited over `scene` (the background colour
/// already holding sky and aerial perspective): `scene * T' + inscatter * f`
/// with `f = exp(-entry / fade_distance)` (one without a fade distance) and
/// `T' = 1 - f (1 - T)`.
pub fn composite(
    frame: &CloudFrame,
    dir: [f64; 3],
    scene_distance: Option<f64>,
    scene: [f64; 3],
    sun: Option<([f64; 3], [f64; 3])>,
    ambient: [f64; 3],
) -> [f64; 3] {
    let m = march(frame, dir, scene_distance, sun, ambient);
    let f = fade(&frame.settings, m.entry);
    let t = 1.0 - f * (1.0 - m.transmittance);
    std::array::from_fn(|k| scene[k] * t + m.inscatter[k] * f)
}
