//! Copies a mesh asset into a new one with a generated second UV set, for `engine project
//! unwrap-uv2`.
//!
//! The unwrap is a third-party crate, `uvunwrap`, which cannot be interrupted and takes far more
//! than linear time on some meshes. So only the command line calls this, never the runtime, the
//! editor or the MCP server. The conditions of its approval are in
//! `docs/decisions/lightmap-baker.md`, Decision 3.
use super::error::LightmapToolError;
use super::publish::files::{self, DOCUMENT_LIMIT, MESH_LIMIT};
use super::publish::json::{self, Document};
use super::publish::rollback::{Failure, Transaction};
use super::publish::{Change, lock};
use super::types::{FaultKind, PublishStep, Result};
use engine_lightmap::{
    BakeInput, BakeInstance, BakeMaterial, BakeMesh, BakeReceiver, BakeSettings, BakeSide,
    LightmapError, Sky, Uv2Problem, plan,
};
use engine_project::content::{Mesh, load_mesh};
use engine_project::{Asset, Error, Project, schema::read_bounded};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use uvunwrap::{Atlas, Density, MeshInput, Options, OutputMesh, OutputVertex};

/// Most triangles of a mesh. An ordinary mesh takes a time that grows with their number.
const MAX_TRIANGLES: usize = 200_000;
/// Most triangles around one point. The overlap check of the unwrapper compares nearly all pairs
/// of slivers that share a point: about a second for this many, and ten for 10,000.
const MAX_FAN: usize = 4096;
/// Most assets that the project loader accepts.
const MAX_ASSETS: usize = 65536;
/// The unwrapper splits charts by recursion, in the worst case once per triangle.
const STACK_BYTES: usize = 256 * 1024 * 1024;

/// Texels per metre that a bake uses by default. The unwrapper leaves 4 texels between charts at
/// this density. With a fixed page of 1024 texels instead, the charts of a small mesh would lie a
/// fraction of a texel apart in the bake, and light would bleed between them.
const DENSITY: f64 = 8.0;
/// Range of the edge, in texels, of a square with the area of the surface. It bounds the page of
/// a very large mesh, and keeps the gaps from taking nearly all of it for a very small one.
const SURFACE_EDGE: [f64; 2] = [4.0, 1024.0];
/// Longest diagonal of the mesh in texels, which bounds the page of a long and narrow mesh.
const MAX_DIAGONAL: f64 = 2048.0;

/// Region edges in texels at which the result must pass the checks of the baker. Overlaps depend
/// on the size, because they are counted at texel centres. The largest region is 2048; the first
/// size stays below it, because the baker leaves out the area of triangles that it drops.
const CHECKED_EDGES: [u32; 6] = [2000, 1024, 512, 256, 128, 64];

const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// The mesh asset that [`unwrap_uv2`] made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnwrapReport {
    /// ID of the new asset.
    pub asset: String,
    /// Its project-relative path with `/`.
    pub path: String,
    /// ID of the mesh that was copied.
    pub source: String,
    /// Triangles of both meshes.
    pub triangles: usize,
    /// Vertices of the source.
    pub source_vertices: usize,
    /// Vertices of the new mesh. Those on the rim of a chart are doubled, and those that no
    /// triangle uses are left out.
    pub vertices: usize,
    /// Pieces that the surface was cut into.
    pub charts: u32,
    /// Triangles without an area in the second UV set, because they are too thin. They take the
    /// light of one point of the surface beside them.
    pub flat_triangles: usize,
}

/// Copies the mesh asset `mesh` into the new asset `output_id` and gives the copy a second UV set
/// that the baker accepts. The source stays as it is, also when it has a second UV set already.
///
/// The new file lies beside that of the source, and the manifest declares it. Triangles keep their
/// order, and every vertex keeps its position, normal, UV and colour. The same source gives the
/// same bytes.
///
/// Nothing is written before the result has passed the checks of the baker. Then the lock of the
/// project is taken, whose file `.lightmap-bake.lock` stays. An error while writing undoes every
/// change. A crash between the two files leaves a mesh that the manifest does not list; the next
/// call with the same arguments adopts it.
///
/// The call blocks until it is done, up to minutes for the largest meshes, and cannot be cancelled.
///
/// # Errors
/// - [`LightmapToolError::Project`] with one of these codes:
///   - `lightmap.unwrap.id`: `output_id` is not a valid asset ID.
///   - `lightmap.unwrap.exists`: the asset exists, the file for it belongs to an asset with another
///     ID, or an unlisted file with other content stands in its place.
///   - `lightmap.unwrap.limit`: the mesh has more than 200,000 triangles, more than 4096 around
///     one point, or the result is larger than the 64 MiB that the loader reads.
///   - `lightmap.unwrap.unsupported`: the mesh file holds data that the copy would lose.
///   - `lightmap.unwrap.degenerate`: triangles are too thin to get a place in the second UV set.
///   - `lightmap.unwrap.failed`: the unwrapper refused the mesh, or the baker its result.
///   - that of a project, mesh or file that cannot be read or written.
/// - [`LightmapToolError::Bake`] with [`LightmapError::Limit`]: the manifest is full, or would be
///   larger than the loader reads. With [`LightmapError::Internal`]: the unwrapper panicked or
///   returned another mesh.
/// - [`LightmapToolError::Busy`]: a bake or clear of the project is running.
/// - [`LightmapToolError::Conflict`]: the manifest or the source changed meanwhile.
/// - [`LightmapToolError::Restore`]: a change could not be undone.
pub fn unwrap_uv2(manifest: &Path, mesh: &str, output_id: &str) -> Result<UnwrapReport> {
    let prepared = Prepared::new(manifest, mesh, output_id)?;
    prepared.publish(None)?;
    Ok(prepared.report)
}

fn refused(code: &str, message: impl Into<String>) -> LightmapToolError {
    Error::new(code, message).into()
}

fn degenerate(count: usize, triangles: usize) -> LightmapToolError {
    refused(
        "lightmap.unwrap.degenerate",
        format!(
            "{count} of {triangles} triangles are too thin to get a place in the second UV set, and \
             no larger triangle touches them. Merge their vertices or delete them, then import the \
             mesh again"
        ),
    )
}

/// Everything that is written, decided before the first write.
struct Prepared {
    root: PathBuf,
    source: PathBuf,
    source_bytes: Vec<u8>,
    target: PathBuf,
    mesh: Vec<u8>,
    manifest: Change,
    report: UnwrapReport,
}

impl Prepared {
    fn new(manifest: &Path, mesh: &str, output_id: &str) -> Result<Self> {
        // Read before the project is loaded: `publish` compares these bytes again, so a change after
        // this line, which the checks below may not have seen, is a conflict.
        let manifest_bytes = read_bounded(manifest, DOCUMENT_LIMIT)?;
        let project = Project::load_for_graph_authoring(manifest)?;
        check_output_id(&project, output_id)?;
        project.require_asset(mesh, "mesh")?;
        let source = project.resolve_asset(mesh)?;
        let target = source.with_file_name(format!(
            "{}.json",
            // Like the name of a scene: safe as a file name and different for every ID.
            files::scene_key(output_id, output_id)
        ));
        let path = project_path(&project.root, &target)?;
        check_target(&project, &target, &path)?;
        let source_bytes = read_bounded(&source, MESH_LIMIT)?;
        let loaded = load_mesh(&source).map_err(|error| error.at(source.as_path(), ""))?;
        refuse_unknown_data(&source_bytes)?;
        check_size(&loaded)?;
        let source_vertices = loaded.vertices.len();
        let copy = unwrapped(loaded)?;

        let asset = Asset {
            id: output_id.to_owned(),
            path: PathBuf::from(&path),
            kind: "mesh".to_owned(),
        };
        let document = Document::parse(manifest_bytes)
            .map_err(|error| error.at(project.manifest.as_path(), ""))?;
        let text = json::add_asset(&document, &asset)?;
        let before = document.text().as_bytes();
        Ok(Self {
            manifest: Change::edit(&project.manifest, before, text, DOCUMENT_LIMIT)?,
            root: project.root,
            source,
            source_bytes,
            target,
            mesh: copy.bytes,
            report: UnwrapReport {
                asset: output_id.to_owned(),
                path,
                source: mesh.to_owned(),
                triangles: copy.triangles,
                source_vertices,
                vertices: copy.vertices,
                charts: copy.charts,
                flat_triangles: copy.flat_triangles,
            },
        })
    }

    /// Writes the mesh, then the manifest that names it. `fault` is for tests.
    fn publish(&self, fault: Option<(PublishStep, FaultKind)>) -> Result<()> {
        let _lock = lock(&self.root)?;
        for (path, before) in [
            (&self.source, Some(self.source_bytes.as_slice())),
            (&self.manifest.path, self.manifest.before.as_deref()),
        ] {
            if !files::holds(path, before)? {
                return Err(LightmapToolError::Conflict { path: path.clone() });
            }
        }
        // The manifest is the one that `check_target` passed, so no asset owns the target. An
        // interrupted run leaves exactly this mesh. Anything else is not ours to replace.
        let existing = files::is_file(&self.target)?;
        if existing && !files::holds(&self.target, Some(&self.mesh))? {
            return Err(refused(
                "lightmap.unwrap.exists",
                format!(
                    "The file {} exists, but the manifest does not list it. Move it away or choose \
                     another output ID",
                    self.report.path
                ),
            ));
        }
        let before = existing.then_some(self.mesh.as_slice());
        let mut transaction = Transaction::new(fault);
        match self.write(before, &mut transaction) {
            Ok(()) => Ok(()),
            Err(Failure::Crash(error)) => Err(error),
            Err(Failure::Error(error)) => Err(transaction.roll_back(error)),
        }
    }

    fn write(
        &self,
        before: Option<&[u8]>,
        transaction: &mut Transaction,
    ) -> std::result::Result<(), Failure> {
        transaction.change(&self.target, before, Some(&self.mesh))?;
        transaction.reached(PublishStep::Payloads)?;
        self.manifest.write(transaction)?;
        transaction.reached(PublishStep::Manifest)
    }
}

/// Applies the rules of the project loader, which would refuse the manifest otherwise.
fn check_output_id(project: &Project, id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 256 || id.starts_with('@') || id.chars().any(char::is_control) {
        return Err(refused(
            "lightmap.unwrap.id",
            "The output ID must have 1 to 256 bytes, no control characters and no @ at the start",
        ));
    }
    if project.assets.contains_key(id) {
        return Err(refused(
            "lightmap.unwrap.exists",
            format!("The asset {id} exists. Choose an output ID that is not in use"),
        ));
    }
    if project.assets.len() >= MAX_ASSETS {
        return Err(LightmapError::Limit {
            what: "assets",
            value: project.assets.len() as u64 + 1,
            max: MAX_ASSETS as u64,
        }
        .into());
    }
    Ok(())
}

/// Refuses a target that an asset names already, for example after its ID was changed in the
/// manifest. Paths are compared as the project loader does, which refuses a file with two entries.
fn check_target(project: &Project, target: &Path, path: &str) -> Result<()> {
    let key = |file: &Path| file.to_string_lossy().to_lowercase();
    let wanted = key(target);
    for id in project.assets.keys() {
        if key(&project.resolve_asset(id)?) == wanted {
            return Err(refused(
                "lightmap.unwrap.exists",
                format!(
                    "The file {path} for the new asset belongs to the asset {id}. Choose another \
                     output ID, or remove that asset and its file first"
                ),
            ));
        }
    }
    Ok(())
}

/// The path of a file below `root`, relative to it and with `/`.
fn project_path(root: &Path, file: &Path) -> Result<String> {
    let parts = file.strip_prefix(root).ok().and_then(|relative| {
        let parts = relative.iter().map(|part| part.to_str());
        parts.collect::<Option<Vec<_>>>()
    });
    let parts = parts.ok_or_else(|| {
        refused(
            "lightmap.path",
            "The path of the mesh is not valid UTF-8 or lies outside the project",
        )
    })?;
    Ok(parts.join("/"))
}

/// The keys of a JSON mesh. The loader skips others, such as skin or morph data of another tool.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "only the names of the keys matter")]
struct MeshKeys {
    #[serde(default)]
    normals: IgnoredAny,
    #[serde(default)]
    uv2: IgnoredAny,
    vertices: Vec<VertexKeys>,
    indices: IgnoredAny,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code, reason = "only the names of the keys matter")]
struct VertexKeys {
    position: IgnoredAny,
    uv: IgnoredAny,
    color: IgnoredAny,
}

/// Refuses data that the loader ignores, because the copy would lose it. A `CGMESH` text file has
/// no room for any.
fn refuse_unknown_data(source: &[u8]) -> Result<()> {
    if source.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Ok(());
    }
    match serde_json::from_slice::<MeshKeys>(source) {
        Ok(_) => Ok(()),
        Err(error) => Err(refused(
            "lightmap.unwrap.unsupported",
            format!("The mesh file holds data that the copy would lose: {error}"),
        )),
    }
}

/// Refuses a mesh on which the unwrapper would take too long or too much memory.
fn check_size(mesh: &Mesh) -> Result<()> {
    let count = mesh.indices.len() / 3;
    if count > MAX_TRIANGLES {
        return Err(refused(
            "lightmap.unwrap.limit",
            format!(
                "The mesh has {count} triangles, more than the limit of {MAX_TRIANGLES}. Split it, \
                 or unwrap it in the modelling tool"
            ),
        ));
    }
    let fan = largest_fan(mesh);
    if fan > MAX_FAN {
        return Err(refused(
            "lightmap.unwrap.limit",
            format!(
                "{fan} triangles meet at one point of the mesh, more than the limit of {MAX_FAN}. \
                 Triangulate that face differently, or unwrap the mesh in the modelling tool"
            ),
        ));
    }
    Ok(())
}

/// The most triangles that meet at one point. Points are compared by position, as the unwrapper
/// joins vertices. A triangle with several corners in one point counts once there.
fn largest_fan(mesh: &Mesh) -> usize {
    let mut around: HashMap<[u32; 3], usize> = HashMap::new();
    for corners in mesh.indices.as_chunks::<3>().0 {
        let points = corners.map(|index| {
            // Adding 0 turns -0 into 0.
            let position = mesh.vertices[index as usize].position;
            position.map(|value| (value + 0.0).to_bits())
        });
        for (corner, point) in points.iter().enumerate() {
            if !points[..corner].contains(point) {
                *around.entry(*point).or_default() += 1;
            }
        }
    }
    around.into_values().max().unwrap_or(0)
}

/// The new mesh file and what the report says about it.
struct Written {
    bytes: Vec<u8>,
    triangles: usize,
    vertices: usize,
    charts: u32,
    flat_triangles: usize,
}

fn unwrapped(source: Mesh) -> Result<Written> {
    let triangles = source.indices.len() / 3;
    let atlas = generate(&source)?;
    let [output] = atlas.meshes.as_slice() else {
        return Err(
            LightmapError::Internal("the unwrapper returned another number of meshes").into(),
        );
    };
    if atlas.chart_count == 0 {
        return Err(degenerate(triangles, triangles));
    }
    let scale = page_scale(atlas.page_count, [atlas.width, atlas.height])?;
    let bytes = serde_json::to_vec(&copy_mesh(source, output, scale)?).map_err(Error::from)?;
    if bytes.len() as u64 > MESH_LIMIT {
        return Err(refused(
            "lightmap.unwrap.limit",
            format!(
                "The new mesh file would have {} bytes, more than the {MESH_LIMIT} that the project \
                 loader reads. Split the mesh",
                bytes.len()
            ),
        ));
    }
    // What is checked is what a bake will read.
    let read: Mesh = serde_json::from_slice(&bytes).map_err(Error::from)?;
    let flat_triangles = corners(&read)
        .filter(|&corners| uv_area2(&read, corners) == 0.0)
        .count();
    check_for_baker(&read).map_err(|error| match error {
        LightmapError::InvalidUv2 {
            problem: Uv2Problem::Degenerate,
            ..
        } => {
            let unplaced = unplaced_triangles(output);
            let count = if unplaced > 0 {
                unplaced
            } else {
                flat_triangles
            };
            degenerate(count, triangles)
        }
        error => refused(
            "lightmap.unwrap.failed",
            format!(
                "The generated UV set does not pass the check of the baker ({error}). Unwrap the \
                 mesh in the modelling tool"
            ),
        ),
    })?;
    Ok(Written {
        bytes,
        triangles,
        vertices: read.vertices.len(),
        charts: atlas.chart_count,
        flat_triangles,
    })
}

/// Runs the unwrapper.
fn generate(mesh: &Mesh) -> Result<Atlas> {
    let positions: Vec<[f32; 3]> = mesh.vertices.iter().map(|v| v.position).collect();
    let options = Options {
        // One page that grows to fit, so that no number of charts needs a second one.
        density: Density::Fixed {
            texels_per_unit: texels_per_unit(mesh)?,
            page_size: None,
        },
        ..Options::default()
    };
    // The mesh format has no material or submesh ranges that `face_materials` could keep apart.
    let input = MeshInput::new(&positions, &mesh.indices);
    on_large_stack(|| uvunwrap::generate(&[input], &options))?.map_err(|error| {
        refused(
            "lightmap.unwrap.failed",
            format!("The unwrapper refused the mesh: {error}"),
        )
    })
}

/// Runs `work` on a thread with [`STACK_BYTES`] of stack. A panic becomes an error.
fn on_large_stack<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T> {
    std::thread::scope(|scope| -> Result<T> {
        let worker = std::thread::Builder::new()
            .name("uv-unwrap".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .map_err(Error::from)?;
        worker
            .join()
            .map_err(|_| LightmapError::Internal("the unwrapper panicked").into())
    })
}

/// The texel density that the gaps between the charts are made for.
fn texels_per_unit(mesh: &Mesh) -> Result<f32> {
    let edge = surface_area(mesh).sqrt();
    if edge <= 0.0 {
        let count = mesh.indices.len() / 3;
        return Err(degenerate(count, count));
    }
    let [least, most] = SURFACE_EDGE;
    let density = DENSITY.clamp(least / edge, most / edge);
    Ok(density.min(MAX_DIAGONAL / diagonal(mesh)) as f32)
}

/// Factors that turn UV coordinates of a page into those of a square that holds it. The page is
/// cropped, so its width and height differ, and without this the baker would stretch the charts.
fn page_scale(pages: u32, size: [u32; 2]) -> Result<[f64; 2]> {
    if pages != 1 {
        return Err(refused(
            "lightmap.unwrap.failed",
            format!(
                "The charts need {pages} pages, but a lightmap region has only one. Split the mesh"
            ),
        ));
    }
    let edge = f64::from(size[0].max(size[1]).max(1));
    Ok(size.map(|side| f64::from(side) / edge))
}

/// The source with the vertices, indices and UVs of `output`.
fn copy_mesh(source: Mesh, output: &OutputMesh, scale: [f64; 2]) -> Result<Mesh> {
    // Without `..`, so that a new field of the format cannot be forgotten here.
    let Mesh {
        normals,
        uv2: _,
        vertices,
        indices,
    } = source;
    let from = |vertex: &OutputVertex| vertex.xref as usize;
    let came_from = |new: &u32| output.vertices.get(*new as usize).map(|vertex| vertex.xref);
    let same = output.indices.len() == indices.len()
        && output.vertices.iter().all(|v| from(v) < vertices.len())
        && output
            .indices
            .iter()
            .zip(&indices)
            .all(|(new, old)| came_from(new) == Some(*old));
    if !same {
        return Err(LightmapError::Internal("the unwrapper returned another mesh").into());
    }
    let copies = output.vertices.iter();
    Ok(Mesh {
        normals: if normals.is_empty() {
            Vec::new()
        } else {
            copies.clone().map(|v| normals[from(v)]).collect()
        },
        uv2: copies
            .clone()
            .map(|v| [0, 1].map(|axis| (f64::from(v.uv[axis]) * scale[axis]) as f32))
            .collect(),
        vertices: copies.map(|v| vertices[from(v)].clone()).collect(),
        indices: output.indices.clone(),
    })
}

/// Triangles that got no place, not even at a point of a chart beside them.
fn unplaced_triangles(output: &OutputMesh) -> usize {
    let unplaced = |corner: &u32| {
        let vertex = output.vertices.get(*corner as usize);
        vertex.is_some_and(|vertex| vertex.chart.is_none())
    };
    let (triangles, _) = output.indices.as_chunks::<3>();
    triangles
        .iter()
        .filter(|corners| corners.iter().all(unplaced))
        .count()
}

/// Lays the mesh out with the baker, once for each of [`CHECKED_EDGES`].
fn check_for_baker(mesh: &Mesh) -> engine_lightmap::Result<()> {
    let uv_area: f64 = corners(mesh)
        .map(|corners| uv_area2(mesh, corners) / 2.0)
        .sum();
    // The edge of a region at 1 texel per metre, as the baker computes it.
    let unit_edge = (surface_area(mesh) / uv_area).sqrt();
    let instance = |edge: u32| BakeInstance {
        entity: "the new mesh".to_owned(),
        mesh: 0,
        world_from_local: IDENTITY,
        material: BakeMaterial {
            tint: [1.0; 3],
            base_color: None,
            metallic: 0.0,
            metallic_roughness: None,
            unlit: false,
            cast_shadows: true,
        },
        receiver: Some(BakeReceiver {
            // Regions are rounded up to whole texels.
            density: ((f64::from(edge) - 0.5) / unit_edge) as f32,
            side: BakeSide::Front,
            seed: 0,
        }),
    };
    let input = BakeInput {
        meshes: vec![BakeMesh {
            positions: mesh.vertices.iter().map(|v| v.position).collect(),
            normals: mesh.normals.clone(),
            uv: mesh.vertices.iter().map(|v| v.uv).collect(),
            uv2: mesh.uv2.clone(),
            colors: vec![[1.0; 3]; mesh.vertices.len()],
            indices: mesh.indices.clone(),
        }],
        textures: Vec::new(),
        instances: CHECKED_EDGES.map(instance).into(),
        lights: Vec::new(),
        sky: Sky::None,
    };
    let settings = BakeSettings {
        texels_per_metre: 1.0,
        max_edge: 2048,
        ..BakeSettings::default()
    };
    plan(&input, &settings, u64::MAX).map(drop)
}

/// The vertices of every triangle. The loader has checked the indices.
fn corners(mesh: &Mesh) -> impl Iterator<Item = [usize; 3]> {
    let (triangles, _) = mesh.indices.as_chunks::<3>();
    triangles
        .iter()
        .map(|corners| corners.map(|vertex| vertex as usize))
}

fn surface_area(mesh: &Mesh) -> f64 {
    let area = |corners: [usize; 3]| {
        let [a, b, c] = corners.map(|vertex| mesh.vertices[vertex].position.map(f64::from));
        let [u, v] = [b, c].map(|end| [0, 1, 2].map(|axis| end[axis] - a[axis]));
        let normal = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        normal.iter().map(|part| part * part).sum::<f64>().sqrt() / 2.0
    };
    corners(mesh).map(area).sum()
}

/// Twice the area of a triangle in the second UV set, or 0 for a height below the spacing of `f32`
/// values near 1. This is the rule of the baker (`uv_area2` in `engine-lightmap/src/atlas`).
fn uv_area2(mesh: &Mesh, corners: [usize; 3]) -> f64 {
    let [a, b, c] = corners.map(|vertex| mesh.uv2[vertex].map(f64::from));
    let side = |from: [f64; 2], to: [f64; 2]| [to[0] - from[0], to[1] - from[1]];
    let [ab, bc, ca] = [side(a, b), side(b, c), side(c, a)];
    let area2 = (ab[0] * ca[1] - ab[1] * ca[0]).abs();
    let longest2 = [ab, bc, ca]
        .map(|[x, y]| x * x + y * y)
        .into_iter()
        .fold(0.0, f64::max);
    if area2 > f64::from(f32::EPSILON) * longest2.sqrt() {
        area2
    } else {
        0.0
    }
}

/// The diagonal of the bounding box.
fn diagonal(mesh: &Mesh) -> f64 {
    let extent2 = [0, 1, 2].map(|axis| {
        let values = mesh.vertices.iter().map(|v| f64::from(v.position[axis]));
        let [least, most] = values.fold([f64::INFINITY, f64::NEG_INFINITY], |[least, most], v| {
            [least.min(v), most.max(v)]
        });
        (most - least) * (most - least)
    });
    extent2.iter().sum::<f64>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::super::publish::support::{Start, TestProject};
    use super::*;
    use engine_project::content::Vertex;
    use serde_json::json;

    fn prepare(project: &TestProject) -> Prepared {
        Prepared::new(&project.manifest(), "panel", "panel-uv2").unwrap()
    }

    #[test]
    fn an_error_while_writing_leaves_the_project_as_it_was() {
        for step in [PublishStep::Payloads, PublishStep::Manifest] {
            let project = TestProject::new(Start::Empty);
            let before = project.files();
            let fault = Some((step, FaultKind::Error));
            let error = prepare(&project).publish(fault).unwrap_err();
            assert_eq!(error.code(), "lightmap.fault");
            assert_eq!(project.files(), before, "{step:?}");
        }
    }

    #[test]
    fn a_run_after_a_crash_adopts_the_mesh() {
        let project = TestProject::new(Start::Empty);
        let before = project.files();
        let prepared = prepare(&project);
        let fault = Some((PublishStep::Payloads, FaultKind::Crash));
        assert!(prepared.publish(fault).is_err());
        let mut crashed = project.files();
        assert!(crashed.remove(&prepared.report.path).is_some());
        assert_eq!(crashed, before, "only a mesh that nothing names is left");
        project.load();

        let report = unwrap_uv2(&project.manifest(), "panel", "panel-uv2").unwrap();
        assert_eq!(report, prepared.report);
        project.load();
    }

    #[test]
    fn a_file_in_the_place_of_the_mesh_is_kept() {
        let project = TestProject::new(Start::Empty);
        let prepared = prepare(&project);
        project.write(&prepared.report.path, b"theirs");
        let before = project.files();
        let error = prepared.publish(None).unwrap_err();
        assert_eq!(error.code(), "lightmap.unwrap.exists");
        assert_eq!(project.files(), before);
    }

    #[test]
    fn a_file_that_changed_during_the_unwrap_is_a_conflict() {
        for (file, key) in [("panel.json", "indices"), ("project.json", "name")] {
            let project = TestProject::new(Start::Empty);
            let prepared = prepare(&project);
            project.edit(file, |document| {
                document[key] = if key == "name" {
                    json!("renamed")
                } else {
                    json!([0, 1, 2])
                };
            });
            let before = project.files();
            let error = prepared.publish(None).unwrap_err();
            assert_eq!(error.code(), "lightmap.conflict", "{file}");
            assert_eq!(project.files(), before, "{file}");
        }
    }

    #[test]
    fn a_triangle_counts_once_around_a_point() {
        // Vertices 0 and 1 are one point, because -0 equals 0.
        let positions = [
            [0.0, 0.0, 0.0],
            [-0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let mesh = |indices: Vec<u32>| Mesh {
            normals: Vec::new(),
            uv2: Vec::new(),
            vertices: positions
                .iter()
                .map(|&position| Vertex {
                    position,
                    uv: [0.0; 2],
                    color: [1.0; 4],
                })
                .collect(),
            indices,
        };
        assert_eq!(largest_fan(&mesh(vec![0, 1, 2])), 1, "two corners");
        assert_eq!(largest_fan(&mesh(vec![0, 1, 0])), 1, "three corners");
        assert_eq!(largest_fan(&mesh(vec![0, 1, 2, 1, 2, 3])), 2);

        // Triangles with two corners in the point reach the same limit as others.
        assert!(check_size(&mesh([0, 1, 2].repeat(MAX_FAN))).is_ok());
        let over = mesh([0, 1, 2].repeat(MAX_FAN + 1));
        let error = check_size(&over).unwrap_err();
        assert_eq!(error.code(), "lightmap.unwrap.limit");
        assert!(error.to_string().contains("4097 triangles"), "{error}");
    }

    #[test]
    fn only_one_page_is_accepted_and_keeps_its_aspect_ratio() {
        assert_eq!(page_scale(1, [100, 25]).unwrap(), [1.0, 0.25]);
        assert_eq!(page_scale(1, [25, 100]).unwrap(), [0.25, 1.0]);
        for pages in [0, 2] {
            let error = page_scale(pages, [100, 100]).unwrap_err();
            assert_eq!(error.code(), "lightmap.unwrap.failed");
        }
    }

    /// Uses at least 1 KiB of stack for each level.
    fn descend(levels: u32) -> u32 {
        let frame = std::hint::black_box([levels as u8; 1024]);
        let below = if levels == 0 { 0 } else { descend(levels - 1) };
        std::hint::black_box(&frame);
        below + 1
    }

    #[test]
    fn the_thread_has_a_deep_stack_and_a_panic_is_an_error() {
        // 32 MiB, far more than a thread gets by default.
        let levels = 32 * 1024;
        assert_eq!(on_large_stack(|| descend(levels)).unwrap(), levels + 1);
        let error = on_large_stack(|| -> u32 { panic!("a bug in the unwrapper") }).unwrap_err();
        assert_eq!(error.code(), "lightmap.internal");
    }
}
