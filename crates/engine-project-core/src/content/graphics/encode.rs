use super::{Chunk, HEADER, Header, Layout, Stream, VERSION, WINDOW, filename, index_hash, source};
use crate::content::{Mesh, Texture, loaders};
use crate::{Project, Result, schema::read_bounded};
use std::io::Write;

/// Cook one declared mesh or texture into a fresh staging root. Mounted IDs
/// resolve through the project but never write to the mount. Use only in a
/// private staging tree. Finished packs have Unix package data mode 0644.
///
/// # Errors
/// Propagates resolution, decode and I/O errors. Existing files are never replaced.
pub fn cook(project: &Project, id: &str) -> Result<()> {
    let (path, kind, limit) = source(project, id)?;
    let bytes = read_bounded(&path, limit)?;
    let digest = *blake3::hash(&bytes).as_bytes();
    let payload = if kind == "mesh" {
        Payload::Mesh(loaders::decode_mesh(&bytes)?)
    } else {
        Payload::Texture(loaders::decode_texture(&bytes)?)
    };
    drop(bytes);
    let header = Header {
        version: VERSION,
        source: digest,
        layout: payload.layout(),
    };
    header.layout.check(kind)?;
    let mut encoded = [b' '; HEADER];
    let (check, metadata) = encoded.split_at_mut(32);
    serde_json::to_writer(&mut *metadata, &header)?;
    check.copy_from_slice(blake3::hash(metadata).as_bytes());
    let mut output = tempfile::NamedTempFile::new_in(&project.root)?;
    output.write_all(&encoded)?;
    let chunks = header.layout.chunks();
    let mut hashes = Vec::with_capacity(chunks.len() * 32);
    let mut staging = Vec::with_capacity(WINDOW);
    for chunk in chunks {
        staging.clear();
        payload.encode(chunk, &mut staging)?;
        hashes.extend_from_slice(blake3::hash(&staging).as_bytes());
        output.write_all(&staging)?;
    }
    output.write_all(&hashes)?;
    output.write_all(&index_hash(&encoded, &hashes))?;
    #[cfg(unix)]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        // The temporary file starts owner-only. Publish only the finished
        // pack with package data permissions, leaving the source untouched.
        output
            .as_file()
            .set_permissions(Permissions::from_mode(0o644))?;
    }
    output.as_file().sync_all()?;
    output
        .persist_noclobber(project.root.join(filename(id)))
        .map_err(|error| error.error)?;
    Ok(())
}

enum Payload {
    Mesh(Mesh),
    Texture(Texture),
}

impl Payload {
    fn layout(&self) -> Layout {
        match self {
            Self::Texture(texture) => Layout::Rgba8 {
                width: texture.width,
                height: texture.height,
            },
            Self::Mesh(mesh) => {
                let mut min = [f32::INFINITY; 3];
                let mut max = [f32::NEG_INFINITY; 3];
                for vertex in &mesh.vertices {
                    for (i, value) in vertex.position.iter().copied().enumerate() {
                        min[i] = min[i].min(value);
                        max[i] = max[i].max(value);
                    }
                }
                Layout::Mesh {
                    vertices: mesh.vertices.len() as u32,
                    indices: mesh.indices.len() as u32,
                    normals: !mesh.normals.is_empty(),
                    uv2: !mesh.uv2.is_empty(),
                    bounds: [min, max],
                }
            }
        }
    }

    fn encode(&self, chunk: Chunk, out: &mut Vec<u8>) -> Result<()> {
        let records = |stride: u32| {
            (chunk.offset / stride) as usize..((chunk.offset + chunk.bytes) / stride) as usize
        };
        match (self, chunk.stream) {
            (Self::Mesh(mesh), Stream::Vertices) => {
                for i in records(48) {
                    let v = &mesh.vertices[i];
                    let n = mesh.normals.get(i).copied().unwrap_or_default();
                    out.extend(
                        v.position
                            .into_iter()
                            .chain(v.uv)
                            .chain(v.color)
                            .chain(n)
                            .flat_map(f32::to_le_bytes),
                    );
                }
            }
            (Self::Mesh(mesh), Stream::Uv2) => {
                for uv in &mesh.uv2[records(8)] {
                    out.extend(uv.iter().copied().flat_map(f32::to_le_bytes));
                }
            }
            (Self::Mesh(mesh), Stream::Indices) => {
                for index in &mesh.indices[records(4)] {
                    out.extend_from_slice(&index.to_le_bytes());
                }
            }
            (Self::Texture(texture), Stream::Mip { size, pitch, .. }) => {
                for row in records(pitch) {
                    mip_row(texture, row as u32, size, out);
                    out.resize(out.len() + (pitch - size[0] * 4) as usize, 0);
                }
            }
            _ => return Err(super::invalid()),
        }
        Ok(())
    }
}

// Match desktop material residency, sampling each level from the original.
fn mip_row(texture: &Texture, y: u32, [width, height]: [u32; 2], out: &mut Vec<u8>) {
    let center = |i: u32, input: u32, output: u32| ((2 * i + 1) * input / (2 * output)) as usize;
    let row = center(y, texture.height, height) * texture.width as usize;
    if width == texture.width {
        out.extend_from_slice(&texture.pixels[row * 4..(row + width as usize) * 4]);
        return;
    }
    for x in 0..width {
        let start = (row + center(x, texture.width, width)) * 4;
        out.extend_from_slice(&texture.pixels[start..start + 4]);
    }
}
