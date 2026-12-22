// The march of a ray through the cloud layer (docs/rendering-clouds.md), shared by the
// full-screen passes and blended surfaces. CPU twin: clouds/model.rs.
//
// Composed after scatter.wgsl and clouds_medium.wgsl. Whoever uses it declares
//   fn engine_cloud_sunlight(irradiance: vec3<f32>, y: f32, cosine: f32) -> vec3<f32>
// the part of `irradiance` that reaches height y above the base, where the direction to
// the sun has vertical cosine `cosine`.
const ENGINE_CLOUD_MAX_RADIANCE: f32 = 60000.0;

// The sun in front of the clouds.
struct EngineCloudSun {
    // Whether the view has one.
    exists: bool,
    // Unit direction toward it.
    toward: vec3<f32>,
    irradiance: vec3<f32>,
}

// The clouds along a ray.
struct EngineCloudMarch {
    // Radiance scattered toward the camera.
    inscatter: vec3<f32>,
    // Share of the light from behind that gets through.
    transmittance: f32,
    // Mean distance of the cloud, weighted by how much each sample hides; the entry of
    // the layer without cloud (m).
    distance: f32,
}

// Dual-lobe Cornette-Shanks phase; `scale` shrinks both asymmetries.
fn engine_cloud_phase(mu: f32, scale: f32) -> f32 {
    return (1.0 - ENGINE_CLOUD_BACK_WEIGHT) * scatter_cornette_shanks(mu, engine_clouds.albedo.w * scale)
        + ENGINE_CLOUD_BACK_WEIGHT * scatter_cornette_shanks(mu, ENGINE_CLOUD_BACK_ANISOTROPY * scale);
}

// Vertical cosine of the sun's direction `t` metres along the view ray, at a
// point y above the base. `mu` is dot(dir, sun).
fn engine_cloud_sun_cosine(sun: vec3<f32>, mu: f32, t: f32, y: f32) -> f32 {
    let radius = engine_clouds.planet.x;
    if radius <= 0.0 {
        return sun.y;
    }
    return clamp(((radius + engine_clouds.layer.y) * sun.y + mu * t) / (radius + y), -1.0, 1.0);
}

// Light scattered at a sample per unit extinction: sun (light march toward it,
// phase, multiple scattering) plus ambient, times the albedo. `cosine` is the vertical
// cosine of the sun's direction there.
fn engine_cloud_source(c: vec3<f32>, y: f32, dir: vec3<f32>, sun: EngineCloudSun, cosine: f32) -> vec3<f32> {
    let h = y / engine_clouds.layer.x;
    var radiance = engine_view.ambient.rgb * (engine_clouds.lighting.y * (ENGINE_CLOUD_AMBIENT_BASE + (1.0 - ENGINE_CLOUD_AMBIENT_BASE) * h));
    var light = vec3<f32>(0.0);
    if sun.exists {
        light = engine_cloud_sunlight(sun.irradiance, y, cosine);
    }
    if any(light > vec3<f32>(0.0)) {
        let steps = u32(engine_clouds.steps.z);
        let dl = engine_clouds.steps.w / f32(steps);
        var tau = 0.0;
        for (var j = 0u; j < steps; j++) {
            let d = (f32(j) + 0.5) * dl;
            tau += engine_cloud_extinction(c + sun.toward * (d * engine_clouds.density.w), engine_cloud_height(y, cosine, d)) * dl;
        }
        let mu = dot(dir, sun.toward);
        var octaves = 1u;
        if engine_clouds.origin.w > 0.5 {
            octaves = ENGINE_CLOUD_MS_OCTAVES;
        }
        var amplitude = 1.0;
        var attenuation = 1.0;
        var scale = 1.0;
        var sun_term = 0.0;
        for (var k = 0u; k < octaves; k++) {
            sun_term += amplitude * engine_cloud_phase(mu, scale) * exp(-tau * attenuation);
            amplitude *= ENGINE_CLOUD_MS_FACTOR;
            attenuation *= ENGINE_CLOUD_MS_FACTOR;
            scale *= ENGINE_CLOUD_MS_FACTOR;
        }
        radiance += light * (sun_term * engine_clouds.lighting.x);
    }
    return min(engine_clouds.albedo.rgb * radiance, vec3<f32>(ENGINE_CLOUD_MAX_RADIANCE));
}

// Larger root t of t^2 + 2 b t + c = 0: where a ray leaves a sphere.
fn engine_cloud_far_root(b: f32, c: f32) -> f32 {
    let root = sqrt(max(b * b - c, 0.0));
    if b > 0.0 {
        return -c / (b + root);
    }
    return root - b;
}

// Smaller root for a ray that enters the sphere from outside (b < 0 < c).
fn engine_cloud_near_root(b: f32, c: f32) -> f32 {
    return c / (sqrt(max(b * b - c, 0.0)) - b);
}

// engine_cloud_interval for the shell around a planet. A ray that dips below the base
// and misses the planet keeps the hollow between its two crossings: it holds no
// cloud, so the march only spends samples on it.
fn engine_cloud_shell_interval(mu: f32, limit: f32) -> vec2<f32> {
    let none = vec2<f32>(0.0, 0.0);
    let height = engine_clouds.layer.y;
    let thickness = engine_clouds.layer.x;
    let radius = engine_clouds.planet.x;
    let altitude = height + engine_clouds.planet.z;
    let b = (radius + height) * mu;
    // |P|^2 - r^2 of the camera for the spheres of the top, base and planet.
    let top = (height - thickness) * (2.0 * radius + height + thickness);
    let base = height * (2.0 * radius + height);
    let ground = altitude * (2.0 * engine_clouds.planet.y + altitude);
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
        reach = min(reach, engine_cloud_near_root(b, ground));
    }
    var start = 0.0;
    if top > 0.0 {
        start = engine_cloud_near_root(b, top);
    } else if height < 0.0 {
        start = engine_cloud_far_root(b, base);
    }
    var end = engine_cloud_far_root(b, top);
    if blocked && height >= 0.0 && b * b > base {
        end = engine_cloud_near_root(b, base);
    }
    return vec2<f32>(start, min(end, reach));
}

// x: entry, y: exit of the layer along the ray from the camera with vertical
// cosine dy, bounded by `limit` (y <= x: none).
fn engine_cloud_interval(dy: f32, limit: f32) -> vec2<f32> {
    if engine_clouds.planet.x > 0.0 {
        return engine_cloud_shell_interval(dy, limit);
    }
    let h0 = engine_clouds.layer.y;
    let thickness = engine_clouds.layer.x;
    if abs(dy) < ENGINE_CLOUD_FLAT_DIRECTION {
        if h0 >= 0.0 && h0 <= thickness {
            return vec2<f32>(0.0, limit);
        }
        return vec2<f32>(0.0, 0.0);
    }
    let a = -h0 / dy;
    let b = (thickness - h0) / dy;
    return vec2<f32>(max(min(a, b), 0.0), min(max(a, b), limit));
}

// March `range` (engine_cloud_interval, not empty) of the ray `dir` from the camera.
fn engine_cloud_march(dir: vec3<f32>, range: vec2<f32>, sun: EngineCloudSun) -> EngineCloudMarch {
    let steps = u32(engine_clouds.steps.y);
    let dt = (range.y - range.x) / f32(steps);
    var out: EngineCloudMarch;
    out.inscatter = vec3<f32>(0.0);
    out.transmittance = 1.0;
    var distance = 0.0;
    for (var i = 0u; i < steps; i++) {
        let t = range.x + (f32(i) + 0.5) * dt;
        let c = engine_clouds.origin.xyz + dir * (t * engine_clouds.density.w);
        let y = engine_cloud_height(engine_clouds.layer.y, dir.y, t);
        let sigma = engine_cloud_extinction(c, y);
        if sigma <= 0.0 {
            continue;
        }
        let cosine = engine_cloud_sun_cosine(sun.toward, dot(dir, sun.toward), t, y);
        let light = engine_cloud_source(c, y, dir, sun, cosine);
        let step_transmittance = exp(-sigma * dt);
        let hidden = out.transmittance * (1.0 - step_transmittance);
        out.inscatter += hidden * light;
        distance += hidden * t;
        out.transmittance *= step_transmittance;
        if out.transmittance < ENGINE_CLOUD_CUTOFF {
            break;
        }
    }
    let opacity = 1.0 - out.transmittance;
    out.distance = select(range.x, clamp(distance / max(opacity, 1.0e-4), range.x, range.y), opacity > 1.0e-4);
    return out;
}

// Factor of the horizon fade on the clouds of a ray that enters the layer after
// `entry` metres.
fn engine_cloud_fade(entry: f32) -> f32 {
    if engine_clouds.layer.w > 0.0 {
        return exp(-entry / engine_clouds.layer.w);
    }
    return 1.0;
}
