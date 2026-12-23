//! A brute-force `f64` integrator to compare the baker with. It shares no code with the baker and
//! uses only its input types. Where it can, it also takes another way to the same integral:
//!
//! - It tests every triangle for every ray.
//! - It samples directions evenly over the hemisphere, with the density `1 / (2 pi)`, and so
//!   carries every cosine and every pi of the rendering equation in the open. The baker samples
//!   with the density `cos / pi`, where they cancel.
//! - It adds the light of every lamp, and integrates a rectangle over a fixed grid of points.
use engine_lightmap::{BakeInput, BakeLightShape, BakeTexture, Sky};
use std::f64::consts::{PI, TAU};

type V = [f64; 3];

fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn minus(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `a + b * s`
fn plus(a: V, b: V, s: f64) -> V {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

fn times(a: V, b: V) -> V {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

fn unit(a: V) -> V {
    let length = dot(a, a).sqrt();
    [a[0] / length, a[1] / length, a[2] / length]
}

/// SplitMix64 (Steele, Lea and Flood 2014).
struct Random(u64);

impl Random {
    /// Uniform in 0..1.
    fn draw(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
    }
}

struct Corner {
    position: V,
    uv: [f64; 2],
    color: V,
}

struct Triangle {
    corners: [Corner; 3],
    instance: usize,
}

struct Hit<'a> {
    triangle: &'a Triangle,
    point: V,
    /// Weights of the second and third corner.
    weights: [f64; 2],
}

pub struct Integrator<'a> {
    input: &'a BakeInput,
    triangles: Vec<Triangle>,
    bounces: u32,
}

impl<'a> Integrator<'a> {
    pub fn new(input: &'a BakeInput, bounces: u32) -> Self {
        let mut triangles = Vec::new();
        for (instance, source) in input.instances.iter().enumerate() {
            let mesh = &input.meshes[source.mesh];
            let columns = source.world_from_local.map(|column| column.map(f64::from));
            let world = |[x, y, z]: V| {
                [0, 1, 2].map(|row| {
                    columns[0][row] * x
                        + columns[1][row] * y
                        + columns[2][row] * z
                        + columns[3][row]
                })
            };
            for chunk in mesh.indices.as_chunks::<3>().0 {
                let corner = |at: usize| {
                    let vertex = chunk[at] as usize;
                    Corner {
                        position: world(mesh.positions[vertex].map(f64::from)),
                        uv: mesh.uv[vertex].map(f64::from),
                        color: mesh.colors[vertex].map(f64::from),
                    }
                };
                triangles.push(Triangle {
                    corners: [corner(0), corner(1), corner(2)],
                    instance,
                });
            }
        }
        Self {
            input,
            triangles,
            bounces,
        }
    }

    /// Irradiance / pi at `point`, without the direct light of the lamps, from `grid * grid` strata
    /// of the hemisphere.
    pub fn texel(&self, point: V, normal: V, grid: usize, seed: u64) -> V {
        let mut random = Random(seed);
        let mut irradiance = [0.0; 3];
        for i in 0..grid {
            for j in 0..grid {
                let height = (i as f64 + random.draw()) / grid as f64;
                let turn = (j as f64 + random.draw()) / grid as f64;
                let direction = about(normal, height, turn);
                let from = plus(point, normal, 1.0e-7);
                let radiance = self.arriving(from, direction, self.bounces, &mut random);
                // One over the density 1 / (2 pi), times the cosine.
                irradiance = plus(irradiance, radiance, TAU * height);
            }
        }
        irradiance.map(|sum| sum / (grid * grid) as f64 / PI)
    }

    /// The radiance that arrives at `from` against `direction`, reflected at most `reflections`
    /// times.
    fn arriving(&self, from: V, direction: V, reflections: u32, random: &mut Random) -> V {
        let Some(hit) = self.nearest(from, direction) else {
            return self.sky(direction);
        };
        let material = &self.input.instances[hit.triangle.instance].material;
        let [a, b, c] = &hit.triangle.corners;
        let mix = |a: f64, b: f64, c: f64| a + (b - a) * hit.weights[0] + (c - a) * hit.weights[1];
        let uv = [0, 1].map(|axis| mix(a.uv[axis], b.uv[axis], c.uv[axis]));
        let vertex = [0, 1, 2].map(|i| mix(a.color[i], b.color[i], c.color[i]));
        let mut base = times(vertex, material.tint.map(f64::from));
        if let Some(texture) = material.base_color {
            let texel = nearest_texel(&self.input.textures[texture], uv);
            base = times(base, [texel[0], texel[1], texel[2]].map(from_srgb));
        }
        if material.unlit {
            return base;
        }
        if reflections == 0 {
            return [0.0; 3];
        }
        let mut metallic = f64::from(material.metallic);
        if let Some(texture) = material.metallic_roughness {
            metallic *= nearest_texel(&self.input.textures[texture], uv)[2];
        }
        let edges = [minus(b.position, a.position), minus(c.position, a.position)];
        let mut normal = unit(cross(edges[0], edges[1]));
        if dot(normal, direction) > 0.0 {
            normal = normal.map(|value| -value);
        }
        let point = plus(hit.point, normal, 1.0e-7);
        let mut irradiance = self.lamps(point, normal);
        let height = random.draw();
        let next = about(normal, height, random.draw());
        let radiance = self.arriving(point, next, reflections - 1, random);
        irradiance = plus(irradiance, radiance, TAU * height);
        // The radiance that leaves a Lambertian surface.
        times(irradiance, base).map(|value| value * (1.0 - metallic) / PI)
    }

    /// Irradiance from all lamps.
    fn lamps(&self, point: V, normal: V) -> V {
        const GRID: usize = 6;
        let mut sum = [0.0; 3];
        for lamp in &self.input.lights {
            let color = lamp.intensity.map(f64::from);
            let clear = |away: V, distance: f64| {
                !lamp.casts_shadows || !self.blocked(point, away, distance)
            };
            let window = |distance: f64, range: f32| {
                let share = 1.0 - (distance / f64::from(range)).powi(4);
                if share > 0.0 { share * share } else { 0.0 }
            };
            let mut from_point = |at: [f32; 3], range: f32, factor: &dyn Fn(V) -> f64| {
                let away = minus(at.map(f64::from), point);
                let distance = dot(away, away).sqrt();
                let toward = unit(away);
                let cosine = dot(toward, normal);
                if cosine > 0.0 && clear(toward, distance) {
                    let falloff = window(distance, range) / (distance * distance);
                    sum = plus(sum, color, cosine * falloff * factor(toward));
                }
            };
            match lamp.shape {
                BakeLightShape::Directional { toward } => {
                    let toward = toward.map(f64::from);
                    let cosine = dot(toward, normal);
                    if cosine > 0.0 && clear(toward, f64::INFINITY) {
                        sum = plus(sum, color, cosine);
                    }
                }
                BakeLightShape::Point { position, range } => {
                    from_point(position, range, &|_| 1.0);
                }
                BakeLightShape::Spot {
                    position,
                    direction,
                    range,
                    cos_inner,
                    cos_outer,
                } => from_point(position, range, &|toward| {
                    let cosine = -dot(toward, direction.map(f64::from));
                    let (inner, outer) = (f64::from(cos_inner), f64::from(cos_outer));
                    let x = (cosine - outer) / (inner - outer);
                    if x <= 0.0 {
                        0.0
                    } else if x >= 1.0 {
                        1.0
                    } else {
                        3.0 * x.powi(2) - 2.0 * x.powi(3)
                    }
                }),
                BakeLightShape::Rectangle {
                    center,
                    direction,
                    tangent,
                    half_size,
                    range,
                    two_sided,
                } => {
                    let [center, direction, tangent] =
                        [center, direction, tangent].map(|axis| axis.map(f64::from));
                    let up = cross(direction, tangent);
                    let [width, height] = half_size.map(|half| 2.0 * f64::from(half));
                    let to_center = minus(center, point);
                    let window = window(dot(to_center, to_center).sqrt(), range);
                    let patch = width * height / (GRID * GRID) as f64;
                    for i in 0..GRID * GRID {
                        let [s, t] = [i % GRID, i / GRID]
                            .map(|index| (index as f64 + 0.5) / GRID as f64 - 0.5);
                        let at = plus(plus(center, tangent, s * width), up, t * height);
                        let away = minus(at, point);
                        let distance2 = dot(away, away);
                        let toward = unit(away);
                        let here = dot(toward, normal);
                        let there = -dot(toward, direction);
                        let there = if two_sided { there.abs() } else { there };
                        if here > 0.0 && there > 0.0 && clear(toward, distance2.sqrt()) {
                            sum = plus(sum, color, window * here * there * patch / distance2);
                        }
                    }
                }
            }
        }
        sum
    }

    fn sky(&self, direction: V) -> V {
        /// The direction of the centre of a face, and those in which s and t grow.
        const FACES: [[V; 3]; 6] = [
            [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, -1.0, 0.0]],
            [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
            [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]],
            [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
            [[0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ];
        match &self.input.sky {
            Sky::None => [0.0; 3],
            Sky::Constant(radiance) => radiance.map(f64::from),
            Sky::Cube {
                edge,
                faces,
                rotation,
                intensity,
            } => {
                // Turned by the conjugate of the quaternion, from the world to the cube.
                let [x, y, z, w] = rotation.map(f64::from);
                let axis = [-x, -y, -z];
                let turned = plus(cross(axis, direction), direction, w);
                let local = plus(direction, cross(axis, turned), 2.0);
                let height = |face: usize| dot(FACES[face][0], local);
                let face = (1..6).fold(0, |best, face| {
                    if height(face) > height(best) {
                        face
                    } else {
                        best
                    }
                });
                let [center, s, t] = FACES[face].map(|axis| dot(axis, local));
                let edge = *edge as usize;
                let [column, row] = [s, t].map(|at| {
                    let at = (at / center + 1.0) / 2.0 * edge as f64;
                    (at.floor() as usize).min(edge - 1)
                });
                let texel = faces[face][row * edge + column];
                texel.map(|value| f64::from(value) * f64::from(*intensity))
            }
        }
    }

    fn nearest(&self, from: V, direction: V) -> Option<Hit<'_>> {
        let mut nearest: Option<(f64, Hit<'_>)> = None;
        for triangle in &self.triangles {
            let Some((distance, weights)) = meet(from, direction, triangle) else {
                continue;
            };
            if nearest.as_ref().is_none_or(|(best, _)| distance < *best) {
                let point = plus(from, direction, distance);
                nearest = Some((
                    distance,
                    Hit {
                        triangle,
                        point,
                        weights,
                    },
                ));
            }
        }
        nearest.map(|(_, hit)| hit)
    }

    /// Whether a mesh that casts shadows is closer than `distance`.
    fn blocked(&self, from: V, direction: V, distance: f64) -> bool {
        self.triangles.iter().any(|triangle| {
            self.input.instances[triangle.instance]
                .material
                .cast_shadows
                && meet(from, direction, triangle)
                    .is_some_and(|(at, _)| at < distance * (1.0 - 1.0e-9))
        })
    }
}

/// The distance and the weights of the second and third corner where a ray meets a triangle: the
/// point of its plane, tested with areas.
fn meet(from: V, direction: V, triangle: &Triangle) -> Option<(f64, [f64; 2])> {
    let [a, b, c] = triangle.corners.each_ref().map(|corner| corner.position);
    let normal = cross(minus(b, a), minus(c, a));
    let slope = dot(normal, direction);
    if slope == 0.0 {
        return None;
    }
    let distance = dot(normal, minus(a, from)) / slope;
    if distance <= 0.0 {
        return None;
    }
    let point = plus(from, direction, distance);
    let whole = dot(normal, normal);
    let share = |from: V, to: V| dot(cross(minus(to, from), minus(point, from)), normal) / whole;
    let (first, second, third) = (share(b, c), share(c, a), share(a, b));
    (first >= 0.0 && second >= 0.0 && third >= 0.0).then_some((distance, [second, third]))
}

/// The direction at the cosine `height` from `axis` and at `turn` of a full turn around it.
fn about(axis: V, height: f64, turn: f64) -> V {
    let other = if axis[0].abs() < 0.5 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let side = unit(cross(axis, other));
    let front = cross(axis, side);
    let radius = (1.0 - height * height).sqrt();
    let (sin, cos) = (TAU * turn).sin_cos();
    let flat = plus(side.map(|v| v * radius * cos), front, radius * sin);
    plus(flat, axis, height)
}

/// The channels of the texel at `uv`, 0..=1, in the encoding of the texture.
fn nearest_texel(texture: &BakeTexture, uv: [f64; 2]) -> [f64; 4] {
    let [column, row] = [0, 1].map(|axis| {
        let edge = f64::from(texture.size[axis]);
        (uv[axis] * edge).floor().clamp(0.0, edge - 1.0) as usize
    });
    let first = 4 * (row * texture.size[0] as usize + column);
    [0, 1, 2, 3].map(|channel| f64::from(texture.pixels[first + channel]) / 255.0)
}

/// IEC 61966-2-1.
fn from_srgb(value: f64) -> f64 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}
