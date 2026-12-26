//! Least-squares fit across smooth edges split by UV2.
use crate::atlas::geometry::{Affine, MAX_EDGE, area_normal, corners, pick, to_texels};
use crate::denoise::TracedRegion;
use crate::error::{LightmapError, Result};
use crate::output::{LightmapImage, Region};
use crate::types::{BakeInput, BakeMesh};
use glam::{DVec2, DVec3};
use std::collections::BTreeMap;

const INVALID: LightmapError = LightmapError::Internal("inconsistent seam input");

/// Fits valid boundary texels in each map after denoising and before dilation.
/// The maps contain the averaged halves of the traced regions.
///
/// # Errors
/// Returns [`LightmapError::Internal`] for inconsistent region or mesh data.
#[doc(hidden)]
pub fn fit_seams(
    input: &BakeInput,
    regions: &[TracedRegion],
    maps: &mut [LightmapImage],
) -> Result<()> {
    let mut systems: Vec<_> = maps.iter().map(|_| System::default()).collect();
    for traced in regions {
        let region = &traced.region;
        let instance = input.instances.get(region.instance).ok_or(INVALID)?;
        let mesh = input.meshes.get(instance.mesh).ok_or(INVALID)?;
        let map = maps.get(region.lightmap).ok_or(INVALID)?;
        let grid = Grid::new(traced, map, Affine::new(&instance.world_from_local))?;
        let edges = edges(mesh)?;
        let system = &mut systems[region.lightmap];
        for group in edges.chunk_by(|a, b| a.key == b.key) {
            // A non-manifold edge has no unambiguous opposite chart.
            if let [a, b] = group {
                grid.connect(mesh, a, b, system)?;
            }
        }
    }
    for (system, map) in systems.iter().zip(maps) {
        system.fit(map);
    }
    Ok(())
}

// Position bits identify split vertices even when the vertex indices differ.
type Key = [u32; 3];

struct Edge {
    key: [Key; 2],
    vertices: [usize; 2],
    triangle: u32,
}

fn edges(mesh: &BakeMesh) -> Result<Vec<Edge>> {
    let mut edges = Vec::with_capacity(mesh.indices.len());
    for triangle in 0..mesh.indices.len() / 3 {
        let triangle = u32::try_from(triangle).map_err(|_| INVALID)?;
        let [a, b, c] = corners(mesh, triangle).ok_or(INVALID)?;
        for mut vertices in [[a, b], [b, c], [c, a]] {
            let position = |index: usize| -> Result<Key> {
                let p = mesh.positions.get(index).ok_or(INVALID)?;
                Ok(p.map(|v| if v == 0.0 { 0 } else { v.to_bits() }))
            };
            let mut key = [position(vertices[0])?, position(vertices[1])?];
            if key[0] > key[1] {
                key.swap(0, 1);
                vertices.swap(0, 1);
            }
            edges.push(Edge {
                key,
                vertices,
                triangle,
            });
        }
    }
    edges.sort_unstable_by_key(|edge| edge.key);
    Ok(edges)
}

impl Edge {
    fn normals(&self, mesh: &BakeMesh, world: &Affine) -> Result<[DVec3; 4]> {
        let indices = corners(mesh, self.triangle).ok_or(INVALID)?;
        let positions = pick(&mesh.positions, indices).ok_or(INVALID)?;
        let face = DVec3::from(area_normal(positions)).normalize_or_zero();
        let transformed = area_normal(positions.map(|point| world.point(point)));
        let winding = DVec3::from(transformed).normalize_or_zero() * world.handedness();
        let [a, b] = self.vertices.map(|index| {
            let normal = mesh.normals.get(index).map(|n| n.map(f64::from));
            let local = normal.map(DVec3::from).and_then(DVec3::try_normalize);
            let global = normal
                .map(|n| DVec3::from(world.normal(n)))
                .and_then(DVec3::try_normalize);
            (local.unwrap_or(face), global.unwrap_or(winding))
        });
        Ok([a.0, b.0, a.1, b.1])
    }

    fn segment(&self, mesh: &BakeMesh, region: &Region) -> Result<[DVec2; 2]> {
        let endpoint = |index: usize| -> Result<DVec2> {
            let uv = mesh.uv2.get(index).ok_or(INVALID)?;
            if !uv.iter().all(|v| (0.0..=1.0).contains(v)) {
                return Err(INVALID);
            }
            Ok(DVec2::from(to_texels(uv.map(f64::from), region.size)))
        };
        let [a, b] = self.vertices;
        Ok([endpoint(a)?, endpoint(b)?])
    }
}

struct Grid<'a> {
    region: &'a Region,
    world: Affine,
    stride: usize,
    owners: Vec<Option<u32>>,
}

impl<'a> Grid<'a> {
    fn new(traced: &'a TracedRegion, map: &LightmapImage, world: Affine) -> Result<Self> {
        let region = &traced.region;
        for axis in 0..2 {
            if !(1..=MAX_EDGE).contains(&region.size[axis])
                || region.origin[axis].saturating_add(region.size[axis]) > map.size[axis]
                || map.size[axis] > MAX_EDGE
            {
                return Err(INVALID);
            }
        }
        let [stride, rows] = map.size.map(|n| n as usize);
        if map.pixels.len() != stride * rows || traced.valid.len() != traced.texels.len() {
            return Err(INVALID);
        }
        let [width, height] = region.size.map(|n| n as usize);
        let mut owners = vec![None; width * height];
        for (texel, &valid) in traced.texels.iter().zip(&traced.valid) {
            let [x, y] = texel.at.map(|n| n as usize);
            if x >= width || y >= height {
                return Err(INVALID);
            }
            if valid {
                owners[y * width + x] = Some(texel.triangle);
            }
        }
        Ok(Self {
            region,
            world,
            stride,
            owners,
        })
    }

    fn connect(&self, mesh: &BakeMesh, a: &Edge, b: &Edge, system: &mut System) -> Result<()> {
        let [p, q] = a.segment(mesh, self.region)?;
        let [r, s] = b.segment(mesh, self.region)?;
        if (p == r && q == s) || p == q || r == s {
            return Ok(());
        }
        // Nonuniform scale can hide a local crease or magnify a small normal split.
        let smooth = a
            .normals(mesh, &self.world)?
            .into_iter()
            .zip(b.normals(mesh, &self.world)?)
            .all(|(x, y)| x.dot(y) >= 1.0 - 1e-6);
        if !smooth {
            return Ok(());
        }
        let length = p.distance(q).max(r.distance(s));
        let count = length.ceil() as u32;
        for i in 0..count {
            let t = (f64::from(i) + 0.5) / f64::from(count);
            let left = self.nearest(p.lerp(q, t), a.triangle);
            let right = self.nearest(r.lerp(s, t), b.triangle);
            if let (Some(x), Some(y)) = (left, right) {
                system.pair(x, y);
            }
        }
        Ok(())
    }

    // Choose the nearest valid tap in the bilinear footprint on this triangle.
    fn nearest(&self, point: DVec2, triangle: u32) -> Option<usize> {
        let [width, height] = self.region.size;
        let corner = (point - DVec2::splat(0.5)).floor();
        let [left, top] = corner.as_ivec2().to_array();
        let mut best = None;
        let mut distance = f64::INFINITY;
        for y in top..=top + 1 {
            for x in left..=left + 1 {
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    continue;
                }
                let index = y as usize * width as usize + x as usize;
                let center = DVec2::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
                let d = center.distance_squared(point);
                if self.owners[index] == Some(triangle) && d < distance {
                    let [u, v] = self.region.origin;
                    let row = (v as usize + y as usize) * self.stride;
                    best = Some(row + u as usize + x as usize);
                    distance = d;
                }
            }
        }
        best
    }
}

#[derive(Default)]
struct System {
    // Give only the touched pixels a row in the linear system.
    rows: BTreeMap<usize, usize>,
    pairs: Vec<[usize; 2]>,
}

impl System {
    fn pair(&mut self, a: usize, b: usize) {
        let pair = [a, b].map(|pixel| {
            let next = self.rows.len();
            *self.rows.entry(pixel).or_insert(next)
        });
        self.pairs.push(pair);
    }

    // Minimise ||x - original||^2 + 8 sum (x_a - x_b)^2. The identity term
    // anchors the mean and keeps the normal matrix positive definite.
    fn multiply(&self, x: &[f64], out: &mut [f64]) {
        out.copy_from_slice(x);
        for &[a, b] in &self.pairs {
            let delta = 8.0 * (x[a] - x[b]);
            out[a] += delta;
            out[b] -= delta;
        }
    }

    fn fit(&self, map: &mut LightmapImage) {
        let mut x = vec![0.0; self.rows.len()];
        for channel in 0..3 {
            for (&pixel, &row) in &self.rows {
                x[row] = f64::from(map.pixels[pixel][channel]);
            }
            self.solve(&mut x);
            for (&pixel, &row) in &self.rows {
                map.pixels[pixel][channel] = x[row].clamp(0.0, 65_504.0) as f32;
            }
        }
    }

    // Conjugate gradients starting at the original values. Stop at a relative
    // residual of 1e-7 or after a bounded number of passes on uneven charts.
    fn solve(&self, x: &mut [f64]) {
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        let mut product = vec![0.0; x.len()];
        self.multiply(x, &mut product);
        let mut residual: Vec<_> = x.iter().zip(&product).map(|(x, ax)| x - ax).collect();
        let mut direction = residual.clone();
        let mut norm = dot(&residual, &residual);
        let tolerance = norm * 1e-14;
        for _ in 0..64 {
            if norm <= tolerance {
                break;
            }
            self.multiply(&direction, &mut product);
            let alpha = norm / dot(&direction, &product);
            for i in 0..x.len() {
                x[i] += alpha * direction[i];
                residual[i] -= alpha * product[i];
            }
            let next = dot(&residual, &residual);
            for (d, r) in direction.iter_mut().zip(&residual) {
                *d = r + (next / norm) * *d;
            }
            norm = next;
        }
    }
}
