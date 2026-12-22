// engine.clouds: a ray-marched cloud layer over sky and geometry
// (docs/rendering-clouds.md). CPU twin: clouds/model.rs.
//
// Composed after scatter.wgsl, clouds_medium.wgsl and atmosphere.wgsl with
// `#import engine::view`. The pixel is scene * T' + inscatter * fade (see
// model.rs).
@group(1) @binding(1) var scene_color: texture_2d<f32>;
@group(1) @binding(2) var scene_depth: texture_depth_2d;
// The view's atmosphere; only read when clouds.lighting.z is 1.
@group(1) @binding(3) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(4) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(5) var lut_sampler: sampler;

const CLOUD_MAX_RADIANCE: f32 = 60000.0;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Dual-lobe Cornette-Shanks phase; `scale` shrinks both asymmetries.
fn cloud_phase(mu: f32, scale: f32) -> f32 {
    return (1.0 - CLOUD_BACK_WEIGHT) * scatter_cornette_shanks(mu, clouds.albedo.w * scale)
        + CLOUD_BACK_WEIGHT * scatter_cornette_shanks(mu, CLOUD_BACK_ANISOTROPY * scale);
}

// Share of the sun's light that reaches height y above the base, where the sun's
// direction has vertical cosine mu: the part of its disk above the planet times
// the transmittance of the air. A flat layer without an atmosphere has no planet
// to hide the sun, so there it fades out toward the horizon plane.
fn cloud_sun_share(y: f32, mu: f32) -> vec3<f32> {
    let air = clouds.lighting.z > 0.5;
    if !air && clouds.planet.x <= 0.0 {
        return vec3<f32>(smoothstep(0.0, CLOUD_SUN_HORIZON, mu));
    }
    let planet = clouds.planet.y;
    let altitude = max(y + clouds.planet.z, 0.0);
    let dip = atan2(sqrt(altitude * (2.0 * planet + altitude)), planet);
    let radius = max(clouds.planet.w, 1.0e-5);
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

// Vertical cosine of the sun's direction `t` metres along the view ray, at a
// point y above the base. `mu` is dot(dir, sun).
fn cloud_sun_cosine(sun: vec3<f32>, mu: f32, t: f32, y: f32) -> f32 {
    let radius = clouds.planet.x;
    if radius <= 0.0 {
        return sun.y;
    }
    return clamp(((radius + clouds.layer.y) * sun.y + mu * t) / (radius + y), -1.0, 1.0);
}

// The sun at a sample.
struct CloudSun {
    // Direction toward it, and its vertical cosine there.
    toward: vec3<f32>,
    cosine: f32,
    // Irradiance before `share` (cloud_sun_share).
    irradiance: vec3<f32>,
    share: vec3<f32>,
}

// Light scattered at a sample per unit extinction: sun (light march toward it,
// phase, multiple scattering) plus ambient, times the albedo.
fn cloud_source(c: vec3<f32>, y: f32, dir: vec3<f32>, sun: CloudSun) -> vec3<f32> {
    let h = y / clouds.layer.x;
    var radiance = engine_view.ambient.rgb * (clouds.lighting.y * (CLOUD_AMBIENT_BASE + (1.0 - CLOUD_AMBIENT_BASE) * h));
    if any(sun.share > vec3<f32>(0.0)) {
        let steps = u32(clouds.steps.z);
        let dl = clouds.steps.w / f32(steps);
        var tau = 0.0;
        for (var j = 0u; j < steps; j++) {
            let d = (f32(j) + 0.5) * dl;
            tau += cloud_extinction(c + sun.toward * (d * clouds.density.w), cloud_height(y, sun.cosine, d)) * dl;
        }
        let mu = dot(dir, sun.toward);
        var octaves = 1u;
        if clouds.origin.w > 0.5 {
            octaves = CLOUD_MS_OCTAVES;
        }
        var amplitude = 1.0;
        var attenuation = 1.0;
        var scale = 1.0;
        var sun_term = 0.0;
        for (var k = 0u; k < octaves; k++) {
            sun_term += amplitude * cloud_phase(mu, scale) * exp(-tau * attenuation);
            amplitude *= CLOUD_MS_FACTOR;
            attenuation *= CLOUD_MS_FACTOR;
            scale *= CLOUD_MS_FACTOR;
        }
        radiance += sun.irradiance * (sun.share * sun_term * clouds.lighting.x);
    }
    return min(clouds.albedo.rgb * radiance, vec3<f32>(CLOUD_MAX_RADIANCE));
}

// Larger root t of t^2 + 2 b t + c = 0: where a ray leaves a sphere.
fn cloud_far_root(b: f32, c: f32) -> f32 {
    let root = sqrt(max(b * b - c, 0.0));
    if b > 0.0 {
        return -c / (b + root);
    }
    return root - b;
}

// Smaller root for a ray that enters the sphere from outside (b < 0 < c).
fn cloud_near_root(b: f32, c: f32) -> f32 {
    return c / (sqrt(max(b * b - c, 0.0)) - b);
}

// cloud_interval for the shell around a planet. A ray that dips below the base
// and misses the planet keeps the hollow between its two crossings: it holds no
// cloud, so the march only spends samples on it.
fn cloud_shell_interval(mu: f32, limit: f32) -> vec2<f32> {
    let none = vec2<f32>(0.0, 0.0);
    let height = clouds.layer.y;
    let thickness = clouds.layer.x;
    let radius = clouds.planet.x;
    let altitude = height + clouds.planet.z;
    let b = (radius + height) * mu;
    // |P|^2 - r^2 of the camera for the spheres of the top, base and planet.
    let top = (height - thickness) * (2.0 * radius + height + thickness);
    let base = height * (2.0 * radius + height);
    let ground = altitude * (2.0 * clouds.planet.y + altitude);
    if b * b <= top || (top > 0.0 && b >= 0.0) {
        return none;
    }
    var reach = limit;
    var blocked = altitude <= 0.0 && b < 0.0;
    if blocked && height < 0.0 {
        return none;
    }
    if altitude > 0.0 && b < 0.0 && b * b > ground {
        blocked = true;
        reach = min(reach, cloud_near_root(b, ground));
    }
    var start = 0.0;
    if top > 0.0 {
        start = cloud_near_root(b, top);
    } else if height < 0.0 {
        start = cloud_far_root(b, base);
    }
    var end = cloud_far_root(b, top);
    if blocked && height >= 0.0 && b * b > base {
        end = cloud_near_root(b, base);
    }
    return vec2<f32>(start, min(end, reach));
}

// x: entry, y: exit of the layer along the ray from the camera with vertical
// cosine dy, bounded by `limit` (y <= x: none).
fn cloud_interval(dy: f32, limit: f32) -> vec2<f32> {
    if clouds.planet.x > 0.0 {
        return cloud_shell_interval(dy, limit);
    }
    let h0 = clouds.layer.y;
    let thickness = clouds.layer.x;
    if abs(dy) < CLOUD_FLAT_DIRECTION {
        if h0 >= 0.0 && h0 <= thickness {
            return vec2<f32>(0.0, limit);
        }
        return vec2<f32>(0.0, 0.0);
    }
    let a = -h0 / dy;
    let b = (thickness - h0) / dy;
    return vec2<f32>(max(min(a, b), 0.0), min(max(a, b), limit));
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let color = textureLoad(scene_color, pixel, 0);
    let depth = textureLoad(scene_depth, pixel, 0);
    var limit = clouds.layer.z;
    if depth < 1.0 {
        limit = min(limit, scatter_view_distance(frag.xy, depth));
    }
    let dir = scatter_view_direction(frag.xy);
    let range = cloud_interval(dir.y, limit);
    if range.y <= range.x {
        return color;
    }
    var toward = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    let has_sun = scatter_sun(&toward, &irradiance);
    // The light list holds the sun as it reaches the camera; the atmosphere
    // keeps the irradiance above the air.
    if clouds.lighting.z > 0.5 && atmosphere.suns[0].w > 0.5 {
        irradiance = atmosphere.suns[0].rgb;
    }
    let steps = u32(clouds.steps.y);
    let dt = (range.y - range.x) / f32(steps);
    var transmittance = 1.0;
    var inscatter = vec3<f32>(0.0);
    for (var i = 0u; i < steps; i++) {
        let t = range.x + (f32(i) + 0.5) * dt;
        let c = clouds.origin.xyz + dir * (t * clouds.density.w);
        let y = cloud_height(clouds.layer.y, dir.y, t);
        let sigma = cloud_extinction(c, y);
        if sigma <= 0.0 {
            continue;
        }
        var sun: CloudSun;
        sun.toward = toward;
        sun.irradiance = irradiance;
        sun.share = vec3<f32>(0.0);
        sun.cosine = cloud_sun_cosine(toward, dot(dir, toward), t, y);
        if has_sun {
            sun.share = cloud_sun_share(y, sun.cosine);
        }
        let light = cloud_source(c, y, dir, sun);
        let step_transmittance = exp(-sigma * dt);
        inscatter += transmittance * light * (1.0 - step_transmittance);
        transmittance *= step_transmittance;
        if transmittance < CLOUD_CUTOFF {
            break;
        }
    }
    var fade = 1.0;
    if clouds.layer.w > 0.0 {
        fade = exp(-range.x / clouds.layer.w);
    }
    let visible = 1.0 - fade * (1.0 - transmittance);
    return vec4<f32>(color.rgb * visible + inscatter * fade, color.a);
}
