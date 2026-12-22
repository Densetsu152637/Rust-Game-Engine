// engine.atmosphere.aerial: opaque geometry becomes
// scene * transmittance + in-scatter along its view distance. Pixels at the
// far plane pass through (the sky pass owns them). Composed after
// atmosphere_march.wgsl.
@group(1) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;
@group(1) @binding(3) var multi_scattering_lut: texture_2d<f32>;
@group(1) @binding(4) var scene_color: texture_2d<f32>;
@group(1) @binding(5) var scene_depth: texture_depth_2d;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Scattering toward geometry `distance` metres away (already multiplied by the
// aerial distance scale).
fn atm_aerial(dir: vec3<f32>, sun: vec3<f32>, distance: f32) -> AtmScatter {
    let range = atm_interval(atmosphere.geometry.z, dir.y);
    if range.y <= range.x {
        return atm_no_scatter();
    }
    // A camera on the surface (z = 0) keeps the full distance: scene geometry
    // may lie below world height 0.
    let stop = min(select(range.y, min(range.y, range.z), range.z > 0.0), distance);
    if stop <= range.x {
        return atm_no_scatter();
    }
    return atm_march(dir.y, sun.y, dot(dir, sun), range.x, stop, AERIAL_STEPS);
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let color = textureLoad(scene_color, pixel, 0);
    let depth = textureLoad(scene_depth, pixel, 0);
    if depth >= 1.0 || atmosphere.layer.z <= 0.0 || atm_sun_count() == 0u {
        return color;
    }
    let dir = atm_view_direction(frag.xy);
    let distance = scatter_view_distance(frag.xy, depth);
    var inscatter = vec3<f32>(0.0);
    // The same for every sun.
    var transmittance = vec3<f32>(1.0);
    for (var i = 0u; i < atm_sun_count(); i++) {
        let sun = atm_sun(i);
        let s = atm_aerial(dir, sun.direction, distance * atmosphere.layer.z);
        inscatter += atm_inscatter(s, dot(dir, sun.direction)) * sun.irradiance;
        transmittance = s.transmittance;
    }
    return vec4<f32>(color.rgb * transmittance + min(inscatter, vec3<f32>(ATM_MAX_RADIANCE)), color.a);
}
