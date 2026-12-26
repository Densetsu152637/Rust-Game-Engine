//! CPU mesh selection and extraction replay. No asset I/O or GPU required.
use engine_replay::{Conditions, Sample, Variant, compare};
use engine_streaming::{CellKey, Grid, GridPlane, HlodLevel, HlodProxy, ProxyView};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SEED: u64 = 473;
const SIZE: i32 = 64;
type Point = [i32; 3];

struct Tile {
    key: CellKey,
    proxy: HlodProxy,
    meshes: [Vec<[Point; 3]>; 3],
    shown: Option<usize>,
}

// Cross sections of a hill, stepped building or bridge deck. Subdivide each
// planar face without changing the outline or either edge shared by neighbours.
fn mesh(kind: i32, divisions: i32) -> Vec<[Point; 3]> {
    let profile: &[(i32, i32)] = match kind {
        0 => &[(0, 0), (16, 8), (32, 12), (48, 8), (64, 0)],
        1 => &[(0, 0), (16, 0), (16, 32), (48, 32), (48, 0), (64, 0)],
        _ => &[(0, 0), (16, 12), (48, 12), (56, 6), (64, 0)],
    };
    let mut triangles = Vec::new();
    for edge in profile.windows(2) {
        let [(x, y), (u, v)] = [edge[0], edge[1]];
        for step in 0..divisions {
            let a = SIZE * step / divisions;
            let b = SIZE * (step + 1) / divisions;
            triangles.push([[x, y, a], [u, v, a], [x, y, b]]);
            triangles.push([[x, y, b], [u, v, a], [u, v, b]]);
        }
    }
    triangles
}

fn tile(x: i32, z: i32, variant: Variant) -> Tile {
    let kind = (x * 17 + SEED as i32) % 3;
    let meshes = [16, 4, 1].map(|n| mesh(kind, n));
    let levels = match variant {
        Variant::Baseline => Vec::new(),
        Variant::Candidate => [400, 1600]
            .into_iter()
            .enumerate()
            .map(|(i, error_mm)| HlodLevel {
                file: format!("{kind}-{i}.json"),
                error_mm,
                triangles: meshes[i + 1].len() as u32,
            })
            .collect(),
    };
    Tile {
        key: CellKey([x, 0, z]),
        proxy: HlodProxy {
            file: format!("{kind}.json"),
            triangles: meshes[0].len() as u32,
            source_triangles: 512,
            levels,
        },
        meshes,
        shown: None,
    }
}

fn extract(tiles: &mut [Tile], grid: &Grid, views: &[ProxyView]) -> Sample {
    let start = Instant::now();
    let mut digest = DefaultHasher::new();
    let mut triangles = 0;
    for tile in tiles {
        let index = tile.proxy.select_level(grid, tile.key, views, tile.shown);
        tile.shown = Some(index);
        tile.key.hash(&mut digest);
        let mesh = &tile.meshes[index];
        triangles += mesh.len() as u64;
        // Each z=0 edge appears exactly once in the first triangle of a strip.
        for [a, b, _] in mesh {
            if a[2] == 0 && b[2] == 0 {
                (a, b).hash(&mut digest);
            }
        }
    }
    Sample {
        state: digest.finish(),
        extraction_ns: u64::try_from(start.elapsed().as_nanos()).ok(),
        work: Some(triangles),
        ..Sample::default()
    }
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (side, frames) = if full { (64, 360) } else { (8, 48) };
    let grid = Grid::new(f64::from(SIZE), GridPlane::Xz).map_err(|e| e.to_string())?;
    let name = format!("{side}x{side} hills, buildings and bridges, single vs projected");
    let mut conditions = Conditions::new(&name, SEED, [1920, 1080], "return flight with cut");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, frames, |variant| {
        let mut tiles: Vec<_> = (0..side)
            .flat_map(|x| (0..side).map(move |z| tile(x, z, variant)))
            .collect();
        move |frame| {
            let extent = f64::from(side * SIZE);
            let phase = frame as f64 / (frames - 1) as f64;
            let x = extent * (1.0 - (2.0 * phase - 1.0).abs());
            let z = if frame == frames / 2 { extent } else { 0.0 };
            let views = [
                ProxyView::perspective([x, 48.0, z], 1.0),
                ProxyView::perspective([0.5 * x, 32.0, 64.0], 1.3),
            ];
            extract(&mut tiles, &grid, &views)
        }
    })?;
    println!("{}", report.json().map_err(|error| error.to_string())?);
    Ok(())
}
