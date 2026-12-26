//! The paths of one texel. The estimator is derived in the documentation of the parent module.
use super::lights::{Light, Lights, Sample};
use super::material::{Materials, Surface};
use super::scene::{Scene, Start};
use super::sky::SkyLight;
use engine_bvh::math::{Vec3, dot, scale, sub};
use engine_bvh::rng::{Pcg, cosine_hemisphere};
use std::f32::consts::FRAC_1_PI;
use std::sync::atomic::{AtomicBool, Ordering};

/// Everything that a path reads.
pub(super) struct Tracer<'a> {
    pub(super) scene: &'a Scene,
    pub(super) materials: &'a Materials<'a>,
    pub(super) lights: &'a Lights,
    pub(super) sky: &'a SkyLight<'a>,
    /// Most reflections between a source and the texel.
    pub(super) bounces: u32,
    /// Paths per texel; even.
    pub(super) samples: u32,
    pub(super) cancel: &'a AtomicBool,
}

/// The light of one texel.
pub(super) struct TexelLight {
    /// Irradiance / pi, each from half of the paths.
    pub(super) halves: [[f32; 3]; 2],
    /// False for a texel inside a solid mesh.
    pub(super) valid: bool,
    pub(super) rays: u64,
}

struct Path {
    radiance: [f32; 3],
    /// The first ray reached a solid mesh from inside.
    inside_solid: bool,
    rays: u64,
}

impl Tracer<'_> {
    /// Traces the paths of a texel, or returns `None` when the bake is cancelled. `seed` names the
    /// random streams: the result depends on nothing else that changes during a bake.
    pub(super) fn texel(&self, start: &Start, seed: u64) -> Option<TexelLight> {
        let count = self.samples / 2;
        let mut light = TexelLight {
            halves: [[0.0; 3]; 2],
            valid: true,
            rays: 0,
        };
        let mut inside_solid = 0;
        for (half, mean) in (0..2_u32).zip(&mut light.halves) {
            // Both halves shift the lattice on their own, so their difference measures the noise.
            // No path has these stream numbers, because there are at most 16384 of them.
            let mut shift = Pcg::for_ray(seed, u32::MAX - half);
            let shift = [shift.next_u32(), shift.next_u32()];
            let mut sum = [0.0_f64; 3];
            for index in 0..count {
                if self.cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let mut rng = Pcg::for_ray(seed, half * count + index);
                let direction = first_direction(start, lattice(index, shift));
                let mut path = self.path(start.origin, direction, &mut rng);
                if !self.lights.direct().is_empty() {
                    let receiver = Sample {
                        position: start.origin,
                        normal: start.normal,
                    };
                    let (direct, rays) =
                        Light::irradiance(self.lights.direct(), self.scene, &receiver, &mut rng);
                    path.add([FRAC_1_PI; 3], direct);
                    path.rays += rays;
                }
                sum = [0, 1, 2].map(|channel| sum[channel] + f64::from(path.radiance[channel]));
                inside_solid += u32::from(path.inside_solid);
                light.rays += path.rays;
            }
            *mean = sum.map(|sum| (sum / f64::from(count.max(1))) as f32);
        }
        light.valid = inside_solid <= count;
        Some(light)
    }

    /// The radiance that arrives along one random path.
    fn path(&self, mut origin: Vec3, mut direction: Vec3, rng: &mut Pcg) -> Path {
        let mut path = Path {
            radiance: [0.0; 3],
            inside_solid: false,
            rays: 0,
        };
        let mut throughput = [1.0_f32; 3];
        for reflections in 0..=self.bounces {
            path.rays += 1;
            let Some(hit) = self.scene.closest(origin, direction) else {
                path.add(throughput, self.sky.radiance(direction));
                break;
            };
            if reflections == 0 {
                path.inside_solid = hit.inside_solid;
            }
            let reflectance = match self.materials.surface(&hit) {
                Surface::Emitter(radiance) => {
                    path.add(throughput, radiance);
                    break;
                }
                Surface::Diffuse(reflectance) => reflectance,
            };
            if reflections == self.bounces {
                break;
            }
            // For both terms below: the BRDF is `reflectance / pi`.
            throughput = [0, 1, 2].map(|channel| throughput[channel] * reflectance[channel]);
            if throughput == [0.0; 3] {
                break;
            }
            let sample = Sample {
                position: hit.position,
                normal: hit.normal,
            };
            let (light, rays) = Light::irradiance(self.lights.all(), self.scene, &sample, rng);
            path.rays += rays;
            path.add(throughput.map(|value| value * FRAC_1_PI), light);
            origin = hit.position;
            direction = cosine_hemisphere(hit.normal, rng.next_f32(), rng.next_f32());
        }
        path
    }
}

impl Path {
    fn add(&mut self, throughput: [f32; 3], light: [f32; 3]) {
        for (channel, radiance) in self.radiance.iter_mut().enumerate() {
            let more = product(throughput[channel], light[channel]);
            *radiance = (*radiance + more).min(f32::MAX);
        }
    }
}

/// `a * b` for factors that are not negative and not NaN, held within the finite range.
pub(super) fn product(a: f32, b: f32) -> f32 {
    if a == 0.0 || b == 0.0 {
        return 0.0;
    }
    (a * b).min(f32::MAX)
}

/// Point `index` of the R2 lattice (Roberts, "The Unreasonable Effectiveness of Quasirandom
/// Sequences", 2018), shifted. Its steps are the fractions `1/g` and `1/g^2` of the whole `u32`
/// range, where `g^3 = g + 1`. With a uniform shift, every point is uniform in the square.
fn lattice(index: u32, shift: [u32; 2]) -> [f32; 2] {
    const STEPS: [u32; 2] = [0xC13F_A9A9, 0x91E1_0DA5];
    [0, 1].map(|axis| {
        let bits = index.wrapping_mul(STEPS[axis]).wrapping_add(shift[axis]);
        // The 24 bits that `f32` holds, so the result stays below 1.
        (bits >> 8) as f32 * (1.0 / 16_777_216.0)
    })
}

/// A cosine-weighted direction about the normal of the texel.
///
/// An interpolated normal leans away from the face, so part of its hemisphere lies behind the
/// surface, where a ray would only see the inside of the mesh. That part is mirrored to the front.
fn first_direction(start: &Start, [u1, u2]: [f32; 2]) -> Vec3 {
    let direction = cosine_hemisphere(start.normal, u1, u2);
    let height = dot(direction, start.face_normal);
    if height < 0.0 {
        sub(direction, scale(start.face_normal, 2.0 * height))
    } else {
        direction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn products_of_light_are_finite() {
        assert_eq!(product(0.0, f32::INFINITY), 0.0);
        assert_eq!(product(f32::INFINITY, 0.0), 0.0);
        assert_eq!(product(f32::MAX, 2.0), f32::MAX);
        assert_eq!(product(0.25, 3.0), 0.75);
    }

    #[test]
    fn every_prefix_of_the_lattice_is_even() {
        // Every one of 4 x 4 cells gets its share of 1024 points within 7%. The count of
        // independent random points would already have a standard deviation of 12%.
        let mut cells = [0_u32; 16];
        for index in 0..1024 {
            let [u, v] = lattice(index, [0x1234_5678, 0x9ABC_DEF0]);
            assert!((0.0..1.0).contains(&u) && (0.0..1.0).contains(&v));
            cells[(u * 4.0) as usize * 4 + (v * 4.0) as usize] += 1;
        }
        for count in cells {
            assert!((60..=68).contains(&count), "{cells:?}");
        }
    }

    #[test]
    fn first_rays_leave_the_front_of_the_face() {
        let tilted = (1.0_f32 / 3.0).sqrt();
        let start = Start {
            origin: [0.0; 3],
            normal: [tilted; 3],
            face_normal: [0.0, 1.0, 0.0],
        };
        for index in 0..256 {
            let direction = first_direction(&start, lattice(index, [0, 0]));
            assert!(direction[1] >= 0.0);
            assert!((dot(direction, direction) - 1.0).abs() < 1.0e-5);
        }
    }
}
