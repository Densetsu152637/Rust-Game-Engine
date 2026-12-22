// engine.fog: height fog with wind-advected 3D noise on opaque geometry and
// sky pixels (docs/rendering-fog.md). CPU twin: fog/model.rs.
//
// Composed after scatter.wgsl and fog_medium.wgsl with `#import engine::view`
// and the FOG_NOISE_MASK constant. The medium has extinction
//   sigma_t(p) = density * exp(-falloff * (y - base)) * (1 + amount * (2 n(p) - 1))
// and scatters with albedo and a Cornette-Shanks phase. Along a ray
//   L = scene * T + albedo * (sun * phase * V + ambient + G) * (1 - T),   T = exp(-tau)
// where V (visibility of the sun) and G (light of every other light) are the
// opacity-weighted means of the froxel grid; without a grid V = 1 and G = 0.
@group(1) @binding(1) var scene_color: texture_2d<f32>;
@group(1) @binding(2) var scene_depth: texture_depth_2d;
// The froxel grid of fog_froxel.wgsl; only read when fog.lighting.z > 0.
@group(1) @binding(3) var froxels: texture_3d<f32>;
@group(1) @binding(4) var froxel_sampler: sampler;

const FOG_MAX_RADIANCE: f32 = 60000.0;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Optical depth along dir over `distance` metres (x) and over the part of it
// inside the froxel range (y): noise-modulated midpoint segments over the first
// `noise.z` metres, the analytic height integral beyond.
fn fog_optical_depth(dir: vec3<f32>, distance: f32) -> vec2<f32> {
    let h0 = fog.medium.z;
    let range = fog.lighting.z;
    var tau = 0.0;
    var within = 0.0;
    var marched = 0.0;
    if fog.noise.x > 0.0 {
        let steps = u32(fog.noise.w);
        marched = min(distance, fog.noise.z);
        let dt = marched / f32(steps);
        for (var i = 0u; i < steps; i++) {
            let start = f32(i) * dt;
            let segment = fog_height_depth(h0 + dir.y * start, dir.y, dt) *
                fog_modulation(dir, start + 0.5 * dt);
            tau += segment;
            within += segment * clamp((range - start) / dt, 0.0, 1.0);
        }
    }
    if distance > marched {
        let start = h0 + dir.y * marched;
        tau += fog_height_depth(start, dir.y, distance - marched);
        if range > marched {
            within += fog_height_depth(start, dir.y, min(distance, range) - marched);
        }
    }
    return vec2<f32>(tau, within);
}

// Mean light of the ray through `frag` over `distance` metres, weighted by
// opacity: rgb light of every light but the sun, a visibility of the sun.
// The part of the ray beyond the grid sees an unshadowed sun and nothing else.
fn fog_froxel_light(frag: vec2<f32>, distance: f32, depths: vec2<f32>) -> vec4<f32> {
    let clear = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    let range = fog.lighting.z;
    if range <= 0.0 {
        return clear;
    }
    // Texel k holds the mean up to the end of slice k, at range * ((k + 1) / n)^2.
    let slices = f32(textureDimensions(froxels).z);
    let w = sqrt(clamp(distance / range, 0.0, 1.0)) - 0.5 / slices;
    let mean = textureSampleLevel(froxels, froxel_sampler, vec3<f32>(frag * engine_view.render_size.zw, w), 0.0);
    let total = fog_opacity(depths.x);
    if distance <= range || total <= 0.0 {
        return mean;
    }
    return clear + (mean - clear) * min(fog_opacity(depths.y) / total, 1.0);
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let color = textureLoad(scene_color, pixel, 0);
    let depth = textureLoad(scene_depth, pixel, 0);
    var distance = fog.medium.w;
    if depth < 1.0 {
        distance = scatter_view_distance(frag.xy, depth);
    }
    if distance <= 0.0 {
        return color;
    }
    let dir = scatter_view_direction(frag.xy);
    let depths = fog_optical_depth(dir, distance);
    let transmittance = exp(-depths.x);
    let light = fog_froxel_light(frag.xy, distance, depths);
    var source = engine_view.ambient.rgb * fog.lighting.y + light.rgb;
    var sun = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    if scatter_sun(&sun, &irradiance) {
        source += irradiance * (light.a * fog.lighting.x * scatter_cornette_shanks(dot(dir, sun), fog.albedo.w));
    }
    let inscatter = min(fog.albedo.rgb * source, vec3<f32>(FOG_MAX_RADIANCE)) * (1.0 - transmittance);
    return vec4<f32>(color.rgb * transmittance + inscatter, color.a);
}
