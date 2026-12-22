// engine.fog: height fog with wind-advected 3D noise and fog volumes on opaque
// geometry and sky pixels (docs/rendering-fog.md). The medium is engine::fog; CPU
// twin: fog/model.rs and fog/volume.rs. Along a ray
//   L = scene * T + albedo * (sun * phase * V + ambient + G) * (1 - T),   T = exp(-tau)
// where V (visibility of the sun) and G (light of every other light) are the
// opacity-weighted means of the froxel grid; without a grid V = 1 and G = 0.
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var scene_depth: texture_depth_2d;
// The froxel grid of fog_froxel.wgsl. The view group gets it after this pass.
@group(1) @binding(2) var froxels: texture_3d<f32>;
@group(1) @binding(3) var froxel_sampler: sampler;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let color = textureLoad(scene_color, pixel, 0);
    let ray = engine_fog_depth_ray(frag.xy, textureLoad(scene_depth, pixel, 0));
    if ray.reach <= 0.0 {
        return color;
    }
    let fog = engine_fog_view_terms(ray, frag.xy, froxels, froxel_sampler);
    return vec4<f32>(color.rgb * fog.a + fog.rgb, color.a);
}
