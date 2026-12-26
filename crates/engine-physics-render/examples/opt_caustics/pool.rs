use engine_render_pipeline::GpuContext;

pub(super) const SEED: u64 = 17;

pub(super) fn tiles(side: u32) -> Vec<u8> {
    let tile = side / 8;
    (0..side * side)
        .flat_map(|i| {
            let (x, y) = (i % side, i / side);
            let grout = x.is_multiple_of(tile) || y.is_multiple_of(tile);
            let value = if grout { 48 } else { 120 };
            let shadow = (3 * tile..5 * tile).contains(&x) && y < 6 * tile;
            let dry = x < tile || y >= side - tile;
            let light = if shadow || dry { 0 } else { 255 };
            [value, value + 8, value + 16, light]
        })
        .collect()
}

pub(super) fn normals(side: u32, frame: usize) -> Vec<u8> {
    let phase = frame as f32 * 0.08 + SEED as f32;
    let slope = |i: u32| {
        if frame == 0 {
            0.0
        } else {
            0.34 * (i as f32 * 32.0 / side as f32 + phase).cos()
        }
    };
    (0..side * side)
        .flat_map(|i| {
            let (x, y) = (i % side, i / side);
            let n = glam::Vec3::new(slope(x), -slope(y), 1.0).normalize();
            let [r, g, b] = n.to_array().map(|v| ((v + 1.0) * 127.5).round() as u8);
            [r, g, b, if x > side * 7 / 8 { 0 } else { 255 }]
        })
        .collect()
}

pub(super) fn image(gpu: &GpuContext, side: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pool fixture"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

pub(super) fn upload(gpu: &GpuContext, texture: &wgpu::Texture, pixels: &[u8]) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(texture.width() * 4),
            rows_per_image: Some(texture.height()),
        },
        texture.size(),
    );
}
