// engine.clouds: a ray-marched cloud layer over sky and geometry
// (docs/rendering-clouds.md). CPU twin: clouds/model.rs.
//
// Composed after scatter.wgsl, clouds_medium.wgsl, clouds_march.wgsl and
// atmosphere.wgsl with `#import engine::view`. The pixel is
// scene * T' + inscatter * fade (see model.rs). fs_main marches every pixel;
// clouds_temporal.wgsl holds the passes that march fewer.
@group(1) @binding(0) var<uniform> engine_clouds: EngineClouds;
@group(1) @binding(1) var scene_color: texture_2d<f32>;
@group(1) @binding(2) var scene_depth: texture_depth_2d;
// The view's atmosphere; only read when engine_clouds.lighting.z is 1.
@group(1) @binding(3) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(4) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(5) var lut_sampler: sampler;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Share of the sun's light that reaches height y above the base, where the sun's
// direction has vertical cosine mu: the part of its disk above the planet times
// the transmittance of the air. A flat layer without an atmosphere has no planet
// to hide the sun, so there it fades out toward the horizon plane.
fn cloud_sun_share(y: f32, mu: f32) -> vec3<f32> {
    let air = engine_clouds.lighting.z > 0.5;
    if !air && engine_clouds.planet.x <= 0.0 {
        return vec3<f32>(smoothstep(0.0, ENGINE_CLOUD_SUN_HORIZON, mu));
    }
    let planet = engine_clouds.planet.y;
    let altitude = max(y + engine_clouds.planet.z, 0.0);
    let dip = atan2(sqrt(altitude * (2.0 * planet + altitude)), planet);
    let radius = max(engine_clouds.planet.w, 1.0e-5);
    let disk = smoothstep(-radius, radius, asin(clamp(mu, -1.0, 1.0)) + dip);
    if !air || disk <= 0.0 {
        return vec3<f32>(disk);
    }
    let p = (planet + altitude) * mu;
    let top = atmosphere.geometry.y;
    if altitude <= top {
        return disk * atm_transmittance(altitude, p);
    }
    // Above the air the light crosses it only from where the ray enters the shell.
    let path = atm_interval(altitude, mu);
    if path.y <= path.x {
        return vec3<f32>(disk);
    }
    return disk * atm_transmittance(top, p + path.x);
}

fn engine_cloud_sunlight(irradiance: vec3<f32>, y: f32, cosine: f32) -> vec3<f32> {
    return irradiance * cloud_sun_share(y, cosine);
}

fn cloud_sun() -> EngineCloudSun {
    var sun: EngineCloudSun;
    var toward = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    sun.exists = scatter_sun(&toward, &irradiance);
    // The light list holds the sun as it reaches the camera; the atmosphere
    // keeps the irradiance above the air.
    if engine_clouds.lighting.z > 0.5 && atmosphere.suns[0].w > 0.5 {
        irradiance = atmosphere.suns[0].rgb;
    }
    sun.toward = toward;
    sun.irradiance = irradiance;
    return sun;
}

// `color` behind the clouds `march` (rgb in-scatter, a transmittance) of a ray that
// enters the layer after `entry` metres.
fn cloud_over(color: vec4<f32>, march: vec4<f32>, entry: f32) -> vec4<f32> {
    let fade = engine_cloud_fade(entry);
    let visible = 1.0 - fade * (1.0 - march.a);
    return vec4<f32>(color.rgb * visible + march.rgb * fade, color.a);
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let color = textureLoad(scene_color, pixel, 0);
    let depth = textureLoad(scene_depth, pixel, 0);
    var limit = engine_clouds.layer.z;
    if depth < 1.0 {
        limit = min(limit, scatter_view_distance(frag.xy, depth));
    }
    let dir = scatter_view_direction(frag.xy);
    let range = engine_cloud_interval(dir.y, limit);
    if range.y <= range.x {
        return color;
    }
    let march = engine_cloud_march(dir, range, cloud_sun());
    return cloud_over(color, vec4<f32>(march.inscatter, march.transmittance), range.x);
}
