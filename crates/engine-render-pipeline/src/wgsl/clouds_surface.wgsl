// The clouds between the camera and a surface (engine::fog). engine.clouds covers opaque
// and sky pixels before anything blended is drawn, so blended surfaces march the clouds
// in front of them here. Composed after clouds_medium.wgsl and clouds_march.wgsl with
// their uniform inside engine_fog (clouds/surface.rs).
struct EngineCloudSurface {
    // All zero in a view without clouds.
    medium: EngineClouds,
    // x 1: `sunlight` is irradiance; 0: the share of the first directional light.
    lighting: vec4<f32>,
    // rgb sunlight above the camera at evenly spaced heights, from the base of the
    // layer to its top.
    sunlight: array<vec4<f32>, ENGINE_CLOUD_LIGHT_HEIGHTS>,
}

fn engine_cloud_sunlight(irradiance: vec3<f32>, y: f32, cosine: f32) -> vec3<f32> {
    let height = clamp(y / engine_clouds.layer.x, 0.0, 1.0) * f32(ENGINE_CLOUD_LIGHT_HEIGHTS - 1u);
    let below = min(u32(height), ENGINE_CLOUD_LIGHT_HEIGHTS - 2u);
    let low = engine_fog.clouds.sunlight[below].rgb;
    let high = engine_fog.clouds.sunlight[below + 1u].rgb;
    return irradiance * mix(low, high, height - f32(below));
}

// Whether engine.clouds draws clouds in this view.
fn engine_clouds_exist() -> bool {
    return engine_clouds.density.x > 0.0;
}

// In-scatter (rgb) and transmittance (a) of the clouds along the first `reach` metres of
// the view ray through render pixel `frag`.
fn engine_clouds_in_front(frag: vec2<f32>, reach: f32) -> vec4<f32> {
    let clear = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if !engine_clouds_exist() {
        return clear;
    }
    let dir = scatter_view_direction(frag);
    let range = engine_cloud_interval(dir.y, min(engine_clouds.layer.z, reach));
    if range.y <= range.x {
        return clear;
    }
    var toward = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    var sun: EngineCloudSun;
    sun.exists = scatter_sun(&toward, &irradiance);
    sun.toward = toward;
    sun.irradiance = select(irradiance, vec3<f32>(1.0), engine_fog.clouds.lighting.x > 0.5);
    let march = engine_cloud_march(dir, range, sun);
    let fade = engine_cloud_fade(range.x);
    return vec4<f32>(march.inscatter * fade, 1.0 - fade * (1.0 - march.transmittance));
}
