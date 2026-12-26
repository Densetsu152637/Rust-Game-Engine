//! Direct light at the receiver or a bounce: the light model of the renderer
//! (`engine-render-pipeline/src/wgsl/lighting.wgsl:97-122`).
use super::input_error;
use super::path::product;
use super::scene::Scene;
use crate::error::{LightmapError, Result};
use crate::types::{BakeInput, BakeLight, BakeLightShape};
use engine_bvh::math::{Vec3, add, cross, dot, length, normalize, scale, sub};
use engine_bvh::rng::Pcg;

const MAX_LIGHTS: u64 = 1024;
/// Up to this many lights are all sampled at every bounce; of more, one is chosen.
const ALL_SAMPLED: usize = 4;
/// Squared distance below which the falloff stops rising (`brdf.wgsl:25-27`): 1 cm.
const NEAREST2: f32 = 0.0001;

/// A light in the coordinates of the scene.
pub(super) struct Light {
    intensity: [f32; 3],
    casts_shadows: bool,
    shape: Shape,
}

enum Shape {
    Directional {
        toward: Vec3,
    },
    Point {
        position: Vec3,
        range: f32,
        cone: Option<Cone>,
    },
    Rectangle {
        center: Vec3,
        direction: Vec3,
        /// Half edges.
        right: Vec3,
        up: Vec3,
        /// A quarter of the area.
        quarter: f64,
        range: f32,
        two_sided: bool,
    },
}

struct Cone {
    direction: Vec3,
    cos_inner: f32,
    cos_outer: f32,
}

/// The light that one source sends to a point if nothing is in between.
struct Arrival {
    irradiance: [f32; 3],
    /// Unit direction toward the source, and how far away it is.
    toward: Vec3,
    distance: f32,
    casts_shadows: bool,
}

/// A receiver or a bounce, offset from its surface to avoid self-intersection.
pub(super) struct Sample {
    pub(super) position: Vec3,
    pub(super) normal: Vec3,
}

pub(super) struct Lights {
    direct: Vec<Light>,
    lights: Vec<Light>,
}

impl Lights {
    /// Checks the lights and moves them into the coordinates of `scene`.
    pub(super) fn new(input: &BakeInput, scene: &Scene) -> Result<Self> {
        let count = input.lights.len() as u64;
        if count > MAX_LIGHTS {
            return Err(LightmapError::Limit {
                what: "static lights",
                value: count,
                max: MAX_LIGHTS,
            });
        }
        let placed = |source: &BakeLight| {
            place(source, scene).map_err(|message| input_error(&source.entity, message))
        };
        let direct = input.lights.iter().filter(|source| source.direct);
        Ok(Self {
            lights: input.lights.iter().map(placed).collect::<Result<_>>()?,
            direct: direct.map(placed).collect::<Result<_>>()?,
        })
    }

    pub(super) fn direct(&self) -> &[Light] {
        &self.direct
    }

    pub(super) fn all(&self) -> &[Light] {
        &self.lights
    }
}

impl Light {
    /// An unbiased estimate of the irradiance at `hit` from all lights, and the rays it took.
    ///
    /// Up to [`ALL_SAMPLED`] lights are summed. Of more, one is chosen with a probability in
    /// proportion to its unblocked irradiance here, and the result divided by that probability.
    pub(super) fn irradiance(
        lights: &[Self],
        scene: &Scene,
        hit: &Sample,
        rng: &mut Pcg,
    ) -> ([f32; 3], u64) {
        let mut sum = [0.0; 3];
        let mut rays = 0;
        let mut add_visible = |arrival: &Arrival, factor: f64| {
            if arrival.casts_shadows {
                rays += 1;
                if scene.blocks_light(hit.position, arrival.toward, arrival.distance) {
                    return;
                }
            }
            for (sum, value) in sum.iter_mut().zip(arrival.irradiance) {
                *sum = ((f64::from(*sum) + f64::from(value) * factor) as f32).min(f32::MAX);
            }
        };
        if lights.len() <= ALL_SAMPLED {
            for light in lights {
                if let Some(arrival) = light.arrival(hit, rng) {
                    add_visible(&arrival, 1.0);
                }
            }
            return (sum, rays);
        }
        // A light replaces the choice with the probability of its share in the total so far. In
        // the end, every light was chosen with the probability of its share in the whole.
        let mut total = 0.0;
        let mut chosen: Option<(Arrival, f64)> = None;
        for light in lights {
            let Some(arrival) = light.arrival(hit, rng) else {
                continue;
            };
            let weight: f64 = arrival.irradiance.into_iter().map(f64::from).sum();
            total += weight;
            if f64::from(rng.next_f32()) * total < weight || chosen.is_none() {
                chosen = Some((arrival, weight));
            }
        }
        if let Some((arrival, weight)) = chosen {
            add_visible(&arrival, total / weight);
        }
        (sum, rays)
    }
}

impl Light {
    /// `None` if no light arrives, wherever the shadows fall.
    fn arrival(&self, hit: &Sample, rng: &mut Pcg) -> Option<Arrival> {
        let (factor, toward, distance) = match &self.shape {
            // lighting.wgsl:100-104.
            Shape::Directional { toward } => (dot(hit.normal, *toward), *toward, f32::MAX),
            // lighting.wgsl:115-120.
            Shape::Point {
                position,
                range,
                cone,
            } => {
                let away = sub(*position, hit.position);
                let distance = length(away);
                let toward = normalize(away)?;
                let falloff = window(distance, *range) / (distance * distance).max(NEAREST2);
                let cone = cone.as_ref().map_or(1.0, |cone| cone.factor(toward));
                (dot(hit.normal, toward) * falloff * cone, toward, distance)
            }
            Shape::Rectangle { .. } => self.rectangle(hit, rng)?,
        };
        if factor.is_nan() || factor <= 0.0 {
            return None;
        }
        let irradiance = self.intensity.map(|value| product(value, factor));
        irradiance
            .iter()
            .any(|value| *value > 0.0)
            .then_some(Arrival {
                irradiance,
                toward,
                distance,
                casts_shadows: self.casts_shadows,
            })
    }

    /// The irradiance per unit of luminance from a rectangle, and the point on it that decides
    /// whether it is blocked.
    ///
    /// The renderer has the closed form of the unblocked integral of `cos cos' / r^2` over the
    /// area (`lighting.wgsl:34-76`), times the window of the distance to the centre
    /// (`lighting.wgsl:111-112`). Shadows make it an integral over the visible part. One point is
    /// drawn in each quarter of the rectangle, with the density `1 / quarter`. The sum of
    /// `quarter * cos cos' / r^2` over the four has the integral as its mean. Then one point is
    /// chosen in proportion to its term, and its visibility stands for all four. The mean over
    /// that choice is the sum of the visible terms, so the estimate is unbiased.
    fn rectangle(&self, hit: &Sample, rng: &mut Pcg) -> Option<(f32, Vec3, f32)> {
        let Shape::Rectangle {
            center,
            direction,
            right,
            up,
            quarter,
            range,
            two_sided,
        } = &self.shape
        else {
            return None;
        };
        let mut total = 0.0;
        let mut chosen = None;
        for corner in [[-1.0, -1.0], [0.0, -1.0], [-1.0, 0.0], [0.0, 0.0]] {
            let [u, v] = corner.map(|low| low + rng.next_f32());
            let pick = f64::from(rng.next_f32());
            let point = add(*center, add(scale(*right, u), scale(*up, v)));
            let away = sub(point, hit.position);
            let here = f64::from(dot(hit.normal, away));
            // Positive in front of the rectangle (`lighting.wgsl:35`).
            let there = -f64::from(dot(*direction, away));
            let there = if *two_sided { there.abs() } else { there };
            let distance2 = f64::from(dot(away, away));
            let term = here * there / (distance2 * distance2);
            if !(here > 0.0 && there > 0.0 && term.is_finite()) {
                continue;
            }
            total += term;
            if pick * total < term || chosen.is_none() {
                chosen = Some(away);
            }
        }
        let away = chosen?;
        let to_center = length(sub(*center, hit.position));
        let factor = total * quarter * f64::from(window(to_center, *range));
        Some((
            (factor as f32).min(f32::MAX),
            normalize(away)?,
            length(away),
        ))
    }
}

impl Cone {
    /// 1 inside the inner cone, smoothly to 0 at the outer one (`lighting.wgsl:27-29`).
    fn factor(&self, toward: Vec3) -> f32 {
        let cos = -dot(toward, self.direction);
        let span = self.cos_inner - self.cos_outer;
        if span > 0.0 {
            let t = ((cos - self.cos_outer) / span).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        } else if cos >= self.cos_outer {
            1.0
        } else {
            0.0
        }
    }
}

/// `(1 - (distance / range)^4)^2`, and 0 beyond the range (`brdf.wgsl:17-22`).
fn window(distance: f32, range: f32) -> f32 {
    let ratio = distance / range;
    let square = ratio * ratio;
    let window = (1.0 - square * square).clamp(0.0, 1.0);
    window * window
}

/// Says what is wrong with a light, or places it in the scene.
fn place(source: &BakeLight, scene: &Scene) -> std::result::Result<Light, String> {
    let valid = |value: f32| value.is_finite() && value >= 0.0;
    if !source.intensity.into_iter().all(valid) {
        return Err("the intensity is negative or not finite".to_owned());
    }
    let position = |world: [f32; 3]| {
        let place = scene.to_scene(world);
        let finite = place.iter().all(|value| value.is_finite());
        finite
            .then_some(place)
            .ok_or_else(|| "the position is not finite".to_owned())
    };
    let axis = |axis: [f32; 3]| normalize(axis).ok_or("a direction has no length");
    let reach = |range: f32| {
        (range.is_finite() && range > 0.0)
            .then_some(range)
            .ok_or("the range is not above 0")
    };
    let shape = match source.shape {
        BakeLightShape::Directional { toward } => Shape::Directional {
            toward: axis(toward)?,
        },
        BakeLightShape::Point {
            position: at,
            range,
        } => Shape::Point {
            position: position(at)?,
            range: reach(range)?,
            cone: None,
        },
        BakeLightShape::Spot {
            position: at,
            direction,
            range,
            cos_inner,
            cos_outer,
        } => {
            if !(cos_inner.is_finite() && cos_outer.is_finite()) {
                return Err("the cone is not finite".to_owned());
            }
            Shape::Point {
                position: position(at)?,
                range: reach(range)?,
                cone: Some(Cone {
                    direction: axis(direction)?,
                    cos_inner,
                    cos_outer,
                }),
            }
        }
        BakeLightShape::Rectangle {
            center,
            direction,
            tangent,
            half_size,
            range,
            two_sided,
        } => {
            if !half_size.into_iter().all(valid) {
                return Err("the size is negative or not finite".to_owned());
            }
            let direction = axis(direction)?;
            let tangent = axis(tangent)?;
            // The axes of `lighting.wgsl:38-39`.
            let across = scale(direction, dot(direction, tangent));
            let tangent = axis(sub(tangent, across))?;
            Shape::Rectangle {
                center: position(center)?,
                direction,
                right: scale(tangent, half_size[0]),
                up: scale(cross(direction, tangent), half_size[1]),
                quarter: f64::from(half_size[0]) * f64::from(half_size[1]),
                range: reach(range)?,
                two_sided,
            }
        }
    };
    Ok(Light {
        intensity: source.intensity,
        casts_shadows: source.casts_shadows,
        shape,
    })
}
