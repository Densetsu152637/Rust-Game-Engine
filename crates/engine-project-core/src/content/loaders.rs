use super::*;

/// A mesh vertex.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Vertex {
    /// Position.
    pub position: [f32; 3],
    /// Texture coordinate.
    pub uv: [f32; 2],
    /// RGBA color.
    pub color: [f32; 4],
}
/// An indexed triangle mesh.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Mesh {
    /// Empty selects flat geometric normals; otherwise one normal per vertex.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub normals: Vec<[f32; 3]>,
    /// Empty means no second UV set; otherwise one finite pair per vertex
    /// (glTF `TEXCOORD_1`, v down). Only lightmap bindings read it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uv2: Vec<[f32; 2]>,
    /// The vertices.
    pub vertices: Vec<Vertex>,
    /// Indices into `vertices`, three per triangle.
    pub indices: Vec<u32>,
}
/// A decoded texture.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// RGBA8 pixels, rows from the top.
    pub pixels: Vec<u8>,
}
/// Loads a mesh from a JSON mesh or a `CGMESH 1` text file of at most 64 MiB.
///
/// # Errors
///
/// `asset.mesh.invalid` when the data breaks the format or its limits;
/// `project.document.malformed` for bad JSON; `project.file.too_large` or `project.file.io`
/// when the file cannot be read.
pub fn load_mesh(path: &Path) -> Result<Mesh> {
    let bytes = read_bounded(path, 64 * 1024 * 1024)?;
    decode_mesh(&bytes)
}

/// Decode a bounded mesh snapshot so cache keys describe the exact parsed bytes.
///
/// # Errors
///
/// Returns the format and size errors of [`load_mesh`].
#[doc(hidden)]
pub fn decode_mesh(bytes: &[u8]) -> Result<Mesh> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(Error::new("project.file.too_large", "Mesh exceeds 64 MiB"));
    }
    if bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{') {
        let mesh: Mesh = serde_json::from_slice(bytes)?;
        if (!mesh.normals.is_empty() && mesh.normals.len() != mesh.vertices.len())
            || (!mesh.uv2.is_empty() && mesh.uv2.len() != mesh.vertices.len())
            || mesh.normals.iter().flatten().any(|n| !n.is_finite())
            || mesh.uv2.iter().flatten().any(|n| !n.is_finite())
            || mesh.vertices.is_empty()
            || mesh.vertices.len() > 1_000_000
            || mesh.indices.is_empty()
            || mesh.indices.len() > 3_000_000
            || !mesh.indices.len().is_multiple_of(3)
            || mesh
                .indices
                .iter()
                .any(|&i| i as usize >= mesh.vertices.len())
            || mesh.vertices.iter().any(|v| {
                v.position
                    .iter()
                    .chain(&v.uv)
                    .chain(&v.color)
                    .any(|n| !n.is_finite())
            })
        {
            return Err(Error::new(
                "asset.mesh.invalid",
                "JSON mesh requires bounded finite vertices and valid triangle indices",
            ));
        }
        return Ok(mesh);
    }
    let source =
        std::str::from_utf8(bytes).map_err(|e| Error::new("asset.mesh.invalid", e.to_string()))?;
    let mut tokens = source
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace);
    if tokens.next() != Some("CGMESH") || tokens.next() != Some("1") {
        return Err(Error::new("asset.mesh.invalid", "Expected CGMESH 1"));
    }
    let mut mesh = Mesh::default();
    while let Some(token) = tokens.next() {
        if token != "vertex" || mesh.vertices.len() >= 1_000_000 {
            return Err(Error::new(
                "asset.mesh.invalid",
                "Expected bounded vertex list",
            ));
        }
        let mut n = [0.0_f32; 5];
        for v in &mut n {
            *v = tokens
                .next()
                .and_then(|v| v.parse().ok())
                .filter(|v: &f32| v.is_finite())
                .ok_or_else(|| {
                    Error::new("asset.mesh.invalid", "Vertex requires five finite numbers")
                })?;
        }
        mesh.vertices.push(Vertex {
            position: [n[0], n[1], n[2]],
            uv: [n[3], n[4]],
            color: [1.0; 4],
        });
    }
    if mesh.vertices.is_empty() || !mesh.vertices.len().is_multiple_of(3) {
        return Err(Error::new(
            "asset.mesh.invalid",
            "Mesh requires nonempty triangle list",
        ));
    }
    mesh.indices = (0..mesh.vertices.len() as u32).collect();
    Ok(mesh)
}
/// Loads a PNG or PPM P3 texture of at most 128 MiB and 8192 pixels per side.
///
/// # Errors
///
/// `asset.texture.invalid` when the data is not a valid image within the limits;
/// `project.file.too_large` or `project.file.io` when the file cannot be read.
pub fn load_texture(path: &Path) -> Result<Texture> {
    let bytes = read_bounded(path, 128 * 1024 * 1024)?;
    decode_texture(&bytes)
}

pub(super) fn decode_texture(bytes: &[u8]) -> Result<Texture> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut reader =
            image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(256 * 1024 * 1024);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|e| Error::new("asset.texture.invalid", e.to_string()))?
            .into_rgba8();
        return Ok(Texture {
            width: image.width(),
            height: image.height(),
            pixels: image.into_raw(),
        });
    }
    let source = std::str::from_utf8(bytes)
        .map_err(|_| Error::new("asset.texture.invalid", "Expected PNG or PPM P3"))?;
    let mut tokens = source
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace);
    if tokens.next() != Some("P3") {
        return Err(Error::new(
            "asset.texture.invalid",
            "Expected PNG or PPM P3",
        ));
    }
    let mut number = || {
        tokens
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| Error::new("asset.texture.invalid", "Expected PPM integer"))
    };
    let width = number()?;
    let height = number()?;
    let maximum = number()?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 || maximum != 255 {
        return Err(Error::new(
            "asset.texture.invalid",
            "PPM requires bounded nonempty extent and max value 255",
        ));
    }
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for _ in 0..width * height {
        for _ in 0..3 {
            let v = number()?;
            if v > 255 {
                return Err(Error::new(
                    "asset.texture.invalid",
                    "PPM channel exceeds 255",
                ));
            }
            pixels.push(v as u8);
        }
        pixels.push(255);
    }
    if tokens.next().is_some() {
        return Err(Error::new("asset.texture.invalid", "Trailing PPM data"));
    }
    Ok(Texture {
        width,
        height,
        pixels,
    })
}
