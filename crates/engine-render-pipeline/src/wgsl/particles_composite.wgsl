@group(0) @binding(0) var smoke: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;

@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32(index & 1u), f32(index >> 1u));
    return vec4<f32>(xy * 4.0 - 1.0, 0.0, 1.0);
}

// Renormalize bilinear taps on the visible side of the depth edge. If none
// survive (e.g. a one-pixel foreground wire), preserve the opaque pixel.
@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let scene = textureLoad(depth, vec2<i32>(position.xy), 0);
    let coord = position.xy * 0.5 - 0.5;
    let base = vec2<i32>(floor(coord));
    let limit = vec2<i32>(textureDimensions(smoke)) - vec2<i32>(1);
    var color = vec4<f32>(0.0);
    var weight = 0.0;
    for (var i = 0; i < 4; i++) {
        let offset = vec2<i32>(i & 1, i >> 1u);
        let tap = clamp(base + offset, vec2<i32>(0), limit);
        let sample_depth = textureLoad(depth, tap * 2 + vec2<i32>(1), 0);
        if sample_depth <= scene {
            let kernel = vec2<f32>(1.0) - abs(fract(coord) - vec2<f32>(offset));
            let w = kernel.x * kernel.y / (1.0 + (scene - sample_depth) * 100000.0);
            color += textureLoad(smoke, tap, 0) * w;
            weight += w;
        }
    }
    return color / max(weight, 1e-8);
}
