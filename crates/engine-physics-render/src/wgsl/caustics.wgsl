// Matched overhead view, parallel light along -Z. Receiver alpha encodes
// wet light visibility. Params are stride, pattern flag and two padding words.
@group(0) @binding(0) var normals: texture_2d<f32>;
@group(0) @binding(1) var tiles: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> energy: array<atomic<u32>>;
@group(0) @binding(3) var<uniform> params: vec4u;
@group(0) @binding(4) var result_image: texture_storage_2d<rgba8unorm, write>;

fn deposit(cell: vec2i, size: vec2u, weight: f32) {
    if all(cell >= vec2i(0)) && all(cell < vec2i(size)) {
        let index = u32(cell.y) * size.x + u32(cell.x);
        atomicAdd(&energy[index], u32(256.0 * weight));
    }
}

@compute @workgroup_size(8, 8)
fn scatter(@builtin(global_invocation_id) id: vec3u) {
    let stride = params.x;
    let size = textureDimensions(tiles) / stride;
    if any(id.xy >= size) { return; }
    let p = id.xy * stride;
    let hit = textureLoad(normals, p, 0);
    let light = textureLoad(tiles, p, 0).a;
    if hit.a == 0.0 || light == 0.0 { return; }
    let n = normalize(hit.rgb * 2.0 - 1.0);
    if n.z <= 0.0 { return; }
    let ray = refract(vec3f(0.0, 0.0, -1.0), n, 0.75);
    // The floor lies one eighth of the image height below the interface.
    let offset = ray.xy * vec2f(1.0, -1.0) * (0.125 * f32(size.y) / -ray.z);
    let projected = vec2f(id.xy) + offset;
    let cell = vec2i(floor(projected));
    let f = fract(projected);
    deposit(cell, size, light * (1.0 - f.x) * (1.0 - f.y));
    deposit(cell + vec2i(1, 0), size, light * f.x * (1.0 - f.y));
    deposit(cell + vec2i(0, 1), size, light * (1.0 - f.x) * f.y);
    deposit(cell + vec2i(1, 1), size, light * f.x * f.y);
}

@compute @workgroup_size(8, 8)
fn resolve(@builtin(global_invocation_id) id: vec3u) {
    let p = id.xy;
    let size = textureDimensions(tiles);
    if any(p >= size) { return; }
    let tile = textureLoad(tiles, p, 0);
    var gain = 0.0;
    if tile.a > 0.0 && textureLoad(normals, p, 0).a > 0.0 {
        if params.y != 0u {
            let phase = vec2f(p) * (50.0 / f32(size.y));
            gain = 0.125 * (1.0 + sin(phase.x) * cos(phase.y));
        } else {
            let cell = p / params.x;
            let index = cell.y * (size.x / params.x) + cell.x;
            gain = min(0.5, f32(atomicLoad(&energy[index])) / 2048.0);
        }
    }
    textureStore(result_image, p, vec4f(tile.rgb * (1.0 + gain * tile.a), tile.a));
}
