//! Little-endian, versioned by the source key. Check lengths before allocating.
use crate::content::{Mesh, Vertex};
use blake3::Hash;

const HEADER: usize = 32 + 4 * 4;
pub(super) const MAX_BYTES: u64 = 68_000_000 + HEADER as u64;

pub(super) fn encoded_size(mesh: &Mesh) -> usize {
    HEADER
        + mesh.vertices.len() * 36
        + mesh.normals.len() * 12
        + mesh.uv2.len() * 8
        + mesh.indices.len() * 4
}

pub(super) fn encode(key: Hash, mesh: &Mesh) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(encoded_size(mesh));
    bytes.resize(32, 0);
    for count in [
        mesh.vertices.len(),
        mesh.normals.len(),
        mesh.uv2.len(),
        mesh.indices.len(),
    ] {
        bytes.extend_from_slice(&(count as u32).to_le_bytes());
    }
    for v in &mesh.vertices {
        for n in v.position.iter().chain(&v.uv).chain(&v.color) {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
    }
    for n in mesh
        .normals
        .iter()
        .flatten()
        .chain(mesh.uv2.iter().flatten())
    {
        bytes.extend_from_slice(&n.to_le_bytes());
    }
    for index in &mesh.indices {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    let digest = blake3::keyed_hash(key.as_bytes(), &bytes[32..]);
    bytes[..32].copy_from_slice(digest.as_bytes());
    bytes
}

fn word(input: &mut &[u8]) -> Option<u32> {
    let (bytes, rest) = input.split_first_chunk::<4>()?;
    *input = rest;
    Some(u32::from_le_bytes(*bytes))
}

fn floats<const N: usize>(input: &mut &[u8]) -> Option<[f32; N]> {
    let mut values = [0.0; N];
    for value in &mut values {
        *value = f32::from_bits(word(input)?);
        if !value.is_finite() {
            return None;
        }
    }
    Some(values)
}

pub(super) fn decode(key: Hash, bytes: &[u8]) -> Option<Mesh> {
    let (digest, mut input) = bytes.split_first_chunk::<32>()?;
    if blake3::keyed_hash(key.as_bytes(), input).as_bytes() != digest {
        return None;
    }
    let vertices = word(&mut input)? as usize;
    let normals = word(&mut input)? as usize;
    let uv2 = word(&mut input)? as usize;
    let indices = word(&mut input)? as usize;
    if !(1..=1_000_000).contains(&vertices)
        || !(1..=3_000_000).contains(&indices)
        || !indices.is_multiple_of(3)
        || (normals != 0 && normals != vertices)
        || (uv2 != 0 && uv2 != vertices)
        || input.len() != vertices * 36 + normals * 12 + uv2 * 8 + indices * 4
    {
        return None;
    }
    let mut mesh = Mesh {
        vertices: Vec::with_capacity(vertices),
        normals: Vec::with_capacity(normals),
        uv2: Vec::with_capacity(uv2),
        indices: Vec::with_capacity(indices),
    };
    for _ in 0..vertices {
        mesh.vertices.push(Vertex {
            position: floats(&mut input)?,
            uv: floats(&mut input)?,
            color: floats(&mut input)?,
        });
    }
    for _ in 0..normals {
        mesh.normals.push(floats(&mut input)?);
    }
    for _ in 0..uv2 {
        mesh.uv2.push(floats(&mut input)?);
    }
    for _ in 0..indices {
        let index = word(&mut input)?;
        if index as usize >= vertices {
            return None;
        }
        mesh.indices.push(index);
    }
    Some(mesh)
}
