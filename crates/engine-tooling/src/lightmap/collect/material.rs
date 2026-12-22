//! Meshes, textures and materials of static meshes, with the rules of the built-in lit shader
//! (`engine-render-pipeline/src/wgsl/lit.wgsl`), and the check of the `MeshLods` levels.
use super::{StaticMesh, digest, limits};
use crate::lightmap::Result;
use engine_lightmap::{BakeMaterial, BakeMesh, BakeTexture};
use engine_project::rendering3d::MeshMaterial;
use engine_project::{Project, content};
use std::collections::{BTreeMap, BTreeSet};

/// Largest distance of a coarser level from level 0, as a share of the size of the mesh.
const LOD_TOLERANCE: f64 = 0.05;
/// Most cells along an edge of [`UvGrid`].
const MAX_GRID_EDGE: usize = 512;
/// Most triangle entries of a [`UvGrid`]; a mesh whose triangles lie one on top of another
/// could need far more.
const MAX_GRID_ENTRIES: u64 = 16 * 1024 * 1024;
/// Most point-in-triangle tests of all levels of a scene.
const MAX_LOD_TESTS: u64 = 256 * 1024 * 1024;

/// How the renderer combines the inputs of the material: `texture * vertex colour * tint`
/// (`lit.wgsl:24`) and `metallic * blue` (`lit.wgsl:51`). A texture is an index into the
/// textures of the bake; without one the factor is 1.
pub(super) fn bake_material(
    material: &MeshMaterial,
    base_color: Option<usize>,
    metallic_roughness: Option<usize>,
) -> BakeMaterial {
    let [red, green, blue, _] = material.tint;
    BakeMaterial {
        tint: [red, green, blue],
        base_color,
        metallic: material.metallic,
        metallic_roughness,
        unlit: material.unlit,
        cast_shadows: material.cast_shadows,
    }
}

/// The lists of the baker from a mesh asset. Vertex colours are linear and lose their alpha.
fn bake_mesh(mesh: content::Mesh) -> BakeMesh {
    BakeMesh {
        positions: mesh.vertices.iter().map(|v| v.position).collect(),
        normals: mesh.normals,
        uv: mesh.vertices.iter().map(|v| v.uv).collect(),
        uv2: mesh.uv2,
        colors: mesh
            .vertices
            .iter()
            .map(|v| [v.color[0], v.color[1], v.color[2]])
            .collect(),
        indices: mesh.indices,
    }
}

/// Refuses a scene whose static meshes use too much texture memory, by the sizes that the
/// file headers declare, before any texture is decoded.
///
/// # Errors
/// Returns `lightmap.limit`, and the project errors of an unknown or unreadable texture.
pub(super) fn check_texture_sizes(project: &Project, meshes: &[StaticMesh<'_>]) -> Result<()> {
    let textures: BTreeSet<&str> = meshes
        .iter()
        .flat_map(|mesh| [mesh.base_color(), mesh.metallic_roughness()])
        .flatten()
        .collect();
    let mut total = 0u64;
    for id in textures {
        project.require_asset(id, "texture")?;
        let path = project.resolve_asset(id)?;
        total = total.saturating_add(limits::declared_texture_bytes(&path)?);
        limits::check_texture_bytes(total)?;
    }
    Ok(())
}

/// How a coarser level fits the second UV set of level 0.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LodFit {
    Matches,
    Differs,
    MissingUv2,
}

/// The mesh and texture assets that the bake uses, each loaded once.
pub(super) struct Content<'a> {
    project: &'a Project,
    pub(super) meshes: Vec<BakeMesh>,
    pub(super) textures: Vec<BakeTexture>,
    mesh_hashes: Vec<blake3::Hash>,
    texture_hashes: Vec<blake3::Hash>,
    mesh_ids: BTreeMap<&'a str, usize>,
    texture_ids: BTreeMap<&'a str, usize>,
    texture_bytes: u64,
    lods: BTreeMap<(usize, &'a str), LodFit>,
    lod_tests: u64,
}

impl<'a> Content<'a> {
    pub(super) fn new(project: &'a Project) -> Self {
        Self {
            project,
            meshes: Vec::new(),
            textures: Vec::new(),
            mesh_hashes: Vec::new(),
            texture_hashes: Vec::new(),
            mesh_ids: BTreeMap::new(),
            texture_ids: BTreeMap::new(),
            texture_bytes: 0,
            lods: BTreeMap::new(),
            lod_tests: MAX_LOD_TESTS,
        }
    }

    pub(super) fn mesh_hash(&self, index: usize) -> Option<&blake3::Hash> {
        self.mesh_hashes.get(index)
    }
    pub(super) fn texture_hash(&self, index: usize) -> Option<&blake3::Hash> {
        self.texture_hashes.get(index)
    }

    /// The index of the mesh asset `id` in [`Self::meshes`].
    ///
    /// # Errors
    /// Returns the errors of the asset lookup and of `load_mesh`.
    pub(super) fn mesh(&mut self, id: &'a str) -> Result<usize> {
        if let Some(index) = self.mesh_ids.get(id) {
            return Ok(*index);
        }
        let mesh = bake_mesh(self.load_mesh(id)?);
        let index = self.meshes.len();
        self.mesh_hashes.push(digest::mesh(&mesh));
        self.meshes.push(mesh);
        self.mesh_ids.insert(id, index);
        Ok(index)
    }

    fn load_mesh(&self, id: &str) -> Result<content::Mesh> {
        self.project.require_asset(id, "mesh")?;
        Ok(content::load_mesh(&self.project.resolve_asset(id)?)?)
    }

    /// The index of the texture asset `id` in [`Self::textures`].
    ///
    /// # Errors
    /// Returns `lightmap.limit` when the decoded textures are over the limit, and the errors of
    /// the asset lookup and of `load_texture`.
    fn texture(&mut self, id: &'a str) -> Result<usize> {
        if let Some(index) = self.texture_ids.get(id) {
            return Ok(*index);
        }
        self.project.require_asset(id, "texture")?;
        let texture = content::load_texture(&self.project.resolve_asset(id)?)?;
        self.texture_bytes = self
            .texture_bytes
            .saturating_add(texture.pixels.len() as u64);
        limits::check_texture_bytes(self.texture_bytes)?;
        let texture = BakeTexture {
            size: [texture.width, texture.height],
            pixels: texture.pixels,
        };
        let index = self.textures.len();
        self.texture_hashes.push(digest::texture(&texture));
        self.textures.push(texture);
        self.texture_ids.insert(id, index);
        Ok(index)
    }

    /// The material of `mesh`, with its textures loaded.
    ///
    /// # Errors
    /// Returns the errors of loading a texture.
    pub(super) fn material(&mut self, mesh: &StaticMesh<'a>) -> Result<BakeMaterial> {
        let base_color = mesh.base_color().map(|id| self.texture(id)).transpose()?;
        let metallic_roughness = mesh
            .metallic_roughness()
            .map(|id| self.texture(id))
            .transpose()?;
        Ok(bake_material(mesh.material, base_color, metallic_roughness))
    }

    /// Whether the level `lod` shows the lightmap of the mesh `base` in the right places. A
    /// level that is too costly to check counts as matching.
    ///
    /// # Errors
    /// Returns the errors of loading the mesh.
    pub(super) fn lod_fit(&mut self, base: usize, lod: &'a str) -> Result<LodFit> {
        if let Some(fit) = self.lods.get(&(base, lod)) {
            return Ok(*fit);
        }
        let level = self.load_mesh(lod)?;
        let fit = if level.uv2.is_empty() {
            LodFit::MissingUv2
        } else if self
            .meshes
            .get(base)
            .is_some_and(|base| lod_differs(base, &level, &mut self.lod_tests))
        {
            LodFit::Differs
        } else {
            LodFit::Matches
        };
        self.lods.insert((base, lod), fit);
        Ok(fit)
    }
}

/// Whether a vertex of `level` has UV2 coordinates that belong to a point of `base` farther away
/// than [`LOD_TOLERANCE`] of the size of `base`. Coordinates outside every chart belong to no
/// point. `tests` bounds the work and is used up by it.
fn lod_differs(base: &BakeMesh, level: &content::Mesh, tests: &mut u64) -> bool {
    let Some(grid) = UvGrid::new(base) else {
        return false;
    };
    let allowed = LOD_TOLERANCE * diagonal(&base.positions);
    for (vertex, uv) in level.vertices.iter().zip(&level.uv2) {
        let candidates = grid.candidates(*uv);
        let Some(left) = tests.checked_sub(candidates.len() as u64) else {
            return false;
        };
        *tests = left;
        let nearest = candidates
            .iter()
            .filter_map(|triangle| grid.point(*triangle as usize, *uv))
            .map(|point| distance(point, vertex.position))
            .reduce(f64::min);
        if nearest.is_some_and(|distance| distance > allowed) {
            return true;
        }
    }
    false
}

fn diagonal(positions: &[[f32; 3]]) -> f64 {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    for position in positions {
        for ((low, high), value) in low.iter_mut().zip(&mut high).zip(position) {
            *low = low.min(*value);
            *high = high.max(*value);
        }
    }
    distance(low.map(f64::from), high)
}

fn distance(a: [f64; 3], b: [f32; 3]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - f64::from(b)).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// The triangles of a mesh by the cells of a grid over its second UV set.
struct UvGrid<'a> {
    mesh: &'a BakeMesh,
    edge: usize,
    /// Where the triangles of each cell start in `entries`, with the end of the last one.
    starts: Vec<u32>,
    entries: Vec<u32>,
}

impl<'a> UvGrid<'a> {
    /// `None` when the grid would be too large.
    fn new(mesh: &'a BakeMesh) -> Option<Self> {
        let triangles = mesh.indices.len() / 3;
        let edge = triangles.isqrt().clamp(1, MAX_GRID_EDGE);
        let mut grid = Self {
            mesh,
            edge,
            starts: vec![0; edge * edge + 1],
            entries: Vec::new(),
        };
        let mut total = 0u64;
        for triangle in 0..triangles {
            let [columns, rows] = grid.cells(triangle)?;
            total += (columns.len() * rows.len()) as u64;
            if total > MAX_GRID_ENTRIES {
                return None;
            }
            for row in rows {
                for column in columns.clone() {
                    grid.starts[row * edge + column + 1] += 1;
                }
            }
        }
        let mut sum = 0;
        for start in &mut grid.starts {
            sum += *start;
            *start = sum;
        }
        let mut next = grid.starts.clone();
        grid.entries = vec![0; usize::try_from(total).ok()?];
        for triangle in 0..triangles {
            let [columns, rows] = grid.cells(triangle)?;
            for row in rows {
                for column in columns.clone() {
                    let slot = &mut next[row * edge + column];
                    grid.entries[*slot as usize] = u32::try_from(triangle).ok()?;
                    *slot += 1;
                }
            }
        }
        Some(grid)
    }

    fn cell(&self, value: f32) -> usize {
        ((value.clamp(0.0, 1.0) * self.edge as f32) as usize).min(self.edge - 1)
    }

    /// The vertices of a triangle and their second UV coordinates; `None` for a bad index.
    fn corners(&self, triangle: usize) -> Option<[([f64; 3], [f32; 2]); 3]> {
        let corner = |offset: usize| {
            let index = *self.mesh.indices.get(triangle * 3 + offset)? as usize;
            let position = self.mesh.positions.get(index)?.map(f64::from);
            Some((position, *self.mesh.uv2.get(index)?))
        };
        Some([corner(0)?, corner(1)?, corner(2)?])
    }

    /// The columns and rows that the box of a triangle covers.
    fn cells(&self, triangle: usize) -> Option<[std::ops::Range<usize>; 2]> {
        let corners = self.corners(triangle)?;
        Some([0, 1].map(|axis| {
            let cells = corners.map(|(_, uv)| self.cell(uv[axis]));
            let [a, b, c] = cells;
            a.min(b).min(c)..a.max(b).max(c) + 1
        }))
    }

    fn candidates(&self, uv: [f32; 2]) -> &[u32] {
        let cell = self.cell(uv[1]) * self.edge + self.cell(uv[0]);
        &self.entries[self.starts[cell] as usize..self.starts[cell + 1] as usize]
    }

    /// The point of the triangle at `uv`, if the triangle covers it.
    fn point(&self, triangle: usize, uv: [f32; 2]) -> Option<[f64; 3]> {
        /// Lets a vertex on an edge count as inside after rounding.
        const SLACK: f64 = 1e-4;
        let [(a, uv_a), (b, uv_b), (c, uv_c)] = self.corners(triangle)?;
        let from_a = |to: [f32; 2]| [0, 1].map(|i| f64::from(to[i]) - f64::from(uv_a[i]));
        let cross = |u: [f64; 2], v: [f64; 2]| u[0] * v[1] - u[1] * v[0];
        let (ab, ac, ap) = (from_a(uv_b), from_a(uv_c), from_a(uv));
        let area = cross(ab, ac);
        if area == 0.0 {
            return None;
        }
        let (v, w) = (cross(ap, ac) / area, cross(ab, ap) / area);
        let u = 1.0 - v - w;
        (u >= -SLACK && v >= -SLACK && w >= -SLACK)
            .then(|| [0, 1, 2].map(|i| a[i] * u + b[i] * v + c[i] * w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::content::{Mesh, Vertex};

    /// A square of `size` metres in the XZ plane in `cells` x `cells` quads. Its second UV set
    /// covers 0..1 along `uv2` of the position.
    fn plane(size: f32, cells: usize, uv2: fn(f32, f32) -> [f32; 2]) -> Mesh {
        let mut mesh = Mesh::default();
        for row in 0..=cells {
            for column in 0..=cells {
                let (x, z) = (column as f32 / cells as f32, row as f32 / cells as f32);
                mesh.vertices.push(Vertex {
                    position: [x * size, 0.0, z * size],
                    uv: [x, z],
                    color: [0.5, 0.25, 0.75, 0.1],
                });
                mesh.uv2.push(uv2(x, z));
            }
        }
        let row = cells as u32 + 1;
        for quad in (0..cells as u32).flat_map(|z| (0..cells as u32).map(move |x| z * row + x)) {
            let next = quad + row;
            mesh.indices
                .extend([quad, next, quad + 1, quad + 1, next, next + 1]);
        }
        mesh
    }

    #[test]
    fn a_material_keeps_the_factors_of_the_lit_shader() {
        let material = MeshMaterial {
            tint: [0.5, 0.25, 1.0, 0.125],
            metallic: 0.75,
            cast_shadows: false,
            ..MeshMaterial::default()
        };
        assert_eq!(
            bake_material(&material, Some(2), None),
            BakeMaterial {
                tint: [0.5, 0.25, 1.0],
                base_color: Some(2),
                metallic: 0.75,
                metallic_roughness: None,
                unlit: false,
                cast_shadows: false,
            }
        );
        let unlit = MeshMaterial {
            unlit: true,
            ..MeshMaterial::default()
        };
        let baked = bake_material(&unlit, None, Some(1));
        assert!(baked.unlit && baked.cast_shadows);
        assert_eq!(baked.tint, [1.0; 3]);
        assert_eq!(baked.metallic_roughness, Some(1));
    }

    #[test]
    fn a_mesh_keeps_its_linear_colours_and_both_uv_sets() {
        let mesh = plane(4.0, 1, |x, z| [x * 0.5, z]);
        let baked = bake_mesh(mesh);
        assert_eq!(baked.positions[3], [4.0, 0.0, 4.0]);
        assert_eq!((baked.uv[3], baked.uv2[3]), ([1.0, 1.0], [0.5, 1.0]));
        assert_eq!(baked.colors, vec![[0.5, 0.25, 0.75]; 4]);
        assert_eq!(baked.indices, [0, 2, 1, 1, 2, 3]);
        assert!(baked.normals.is_empty());
    }

    #[test]
    fn a_coarser_level_must_use_the_second_uv_set_alike() {
        let base = bake_mesh(plane(4.0, 8, |x, z| [x, z]));
        let mut tests = MAX_LOD_TESTS;
        let mut differs = |level: &Mesh| lod_differs(&base, level, &mut tests);
        assert!(!differs(&plane(4.0, 3, |x, z| [x, z])));
        // The size of the base is 4 sqrt 2 = 5.66 m, so 0.28 m is allowed. A shift of 0.05 is
        // 0.2 m and one of 0.1 is 0.4 m.
        assert!(!differs(&plane(4.0, 3, |x, z| [x * 0.9 + 0.05, z])));
        assert!(differs(&plane(4.0, 3, |x, z| [x * 0.9 + 0.1, z])));
        assert!(differs(&plane(4.0, 3, |x, z| [z, x])));
        // Coordinates that no triangle covers belong to no point.
        assert!(!differs(&plane(4.0, 3, |x, z| [x + 2.0, z])));
        assert!(tests < MAX_LOD_TESTS);
    }

    #[test]
    fn the_level_check_is_bounded() {
        let base = bake_mesh(plane(4.0, 8, |x, z| [x, z]));
        let swapped = plane(4.0, 8, |x, z| [z, x]);
        let mut tests = 0;
        assert!(!lod_differs(&base, &swapped, &mut tests));
        // Every triangle covers the whole square: 2 x 256 x 256 triangles need 2 x 256 x 256 x
        // 362 x 362 entries.
        let stacked = bake_mesh(plane(4.0, 256, |x, z| {
            [(x * 256.0) % 2.0, (z * 256.0) % 2.0]
        }));
        assert!(UvGrid::new(&stacked).is_none());
    }

    #[test]
    fn damaged_coordinates_do_not_panic() {
        let mut base = bake_mesh(plane(1.0, 2, |x, z| [x, z]));
        base.uv2[0] = [f32::MAX, f32::MIN];
        base.uv2[4] = [-0.0, 1e-40];
        let mut tests = MAX_LOD_TESTS;
        let _ = lod_differs(&base, &plane(1.0, 2, |x, z| [x * 1e30, -z]), &mut tests);
        base.indices[0] = 99;
        assert!(!lod_differs(
            &base,
            &plane(1.0, 2, |x, z| [x, z]),
            &mut tests
        ));
    }
}
