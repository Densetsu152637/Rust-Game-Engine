// The cloud layer: its uniform, noise, weather, extinction and shape
// (docs/rendering-clouds.md). CPU twins: clouds/model.rs, clouds/weather.rs and
// clouds/detail.rs.
//
// The view march, the shadow map and blended surfaces share this text, so they see the
// same clouds. Each declares or substitutes the uniform `engine_clouds` (clouds/gpu.rs).
// Self-contained apart from that and the ENGINE_CLOUD_* constants that clouds/gpu.rs
// injects from the CPU reference. The extinction is
//   sigma_t = density * erode(remap(mix(1, fbm(c'), amount), coverage)) * profile(h)
// with c' the point shifted by the curl noise; the weather changes density, coverage
// and h from place to place.
//
// Shape. The layer lies between two altitudes: a slab, or, with a planet, the
// shell between two spheres around the planet's centre, straight below the
// camera. A point `t` metres along a unit ray that starts `y0` metres above the
// base with vertical cosine `mu` has |P|^2 - r^2 = u, with r the radius of the
// base, and lies u / (|P| + r) above it: that avoids the cancellation of
// |P| - r at planetary radii.
struct EngineClouds {
    // rgb scattering albedo, w forward Cornette-Shanks anisotropy.
    albedo: vec4<f32>,
    // x layer thickness (m), y camera height above the base (m), z maximum
    // march distance (m), w horizon fade distance (m, 0 = off).
    layer: vec4<f32>,
    // x density (1/m), y coverage, z noise amount, w noise frequency (cells/m).
    density: vec4<f32>,
    // x octaves, y primary steps, z light steps, w light distance (m).
    steps: vec4<f32>,
    // xyz camera in noise space (cells, wrapped; wind already applied),
    // w multiple scattering flag.
    origin: vec4<f32>,
    // x sun intensity multiplier, y ambient intensity multiplier, z 1 when the
    // air of an atmosphere attenuates the sun.
    lighting: vec4<f32>,
    // x noise seed, y weather seed, z cells before the weather map repeats.
    seed: vec4<u32>,
    // x radius of the base of the layer (m, 0 = flat), y planet radius (m),
    // z altitude of the base above the planet (m), w sun angular radius.
    planet: vec4<f32>,
    // x curl amount, y erosion amount, zw offset of the weather map (its cells).
    detail: vec4<f32>,
    // x coverage, y density and z height variation of the weather, w its cells per
    // noise cell (0 = no weather).
    weather: vec4<f32>,
}

// Hash of a lattice cell (wrapped to the noise period) to [0, 1).
fn engine_cloud_cell_value(cell: vec3<i32>, seed: u32) -> f32 {
    let mask = i32(ENGINE_CLOUD_NOISE_MASK);
    var v = vec3<u32>(u32(cell.x & mask), u32(cell.y & mask), u32(cell.z & mask));
    v = v * 1664525u + vec3<u32>(1013904223u + seed * 747796405u + 2891336453u);
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v = v ^ (v >> vec3<u32>(16u));
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    return f32(v.x >> 8u) * (1.0 / 16777216.0);
}

// Value noise in [0, 1] with quintic interpolation (the fog's noise).
fn engine_cloud_noise(c: vec3<f32>, seed: u32) -> f32 {
    let base = floor(c);
    let f = c - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let b = vec3<i32>(base);
    let x00 = mix(engine_cloud_cell_value(b, seed), engine_cloud_cell_value(b + vec3<i32>(1, 0, 0), seed), u.x);
    let x10 = mix(engine_cloud_cell_value(b + vec3<i32>(0, 1, 0), seed), engine_cloud_cell_value(b + vec3<i32>(1, 1, 0), seed), u.x);
    let x01 = mix(engine_cloud_cell_value(b + vec3<i32>(0, 0, 1), seed), engine_cloud_cell_value(b + vec3<i32>(1, 0, 1), seed), u.x);
    let x11 = mix(engine_cloud_cell_value(b + vec3<i32>(0, 1, 1), seed), engine_cloud_cell_value(b + vec3<i32>(1, 1, 1), seed), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// Normalised fractal noise in [0, 1].
fn engine_cloud_fbm(c: vec3<f32>) -> f32 {
    let octaves = u32(engine_clouds.steps.x);
    var sum = 0.0;
    var norm = 0.0;
    var amplitude = 1.0;
    var frequency = 1.0;
    for (var i = 0u; i < octaves; i++) {
        sum += amplitude * engine_cloud_noise(c * frequency, engine_clouds.seed.x + i);
        norm += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    return sum / norm;
}

// Gradient of engine_cloud_noise, per cell.
fn engine_cloud_noise_gradient(c: vec3<f32>, seed: u32) -> vec3<f32> {
    let base = floor(c);
    let f = c - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let slope = f * f * (f * (f - 2.0) + 1.0) * 30.0;
    let b = vec3<i32>(base);
    let v000 = engine_cloud_cell_value(b, seed);
    let v100 = engine_cloud_cell_value(b + vec3<i32>(1, 0, 0), seed);
    let v010 = engine_cloud_cell_value(b + vec3<i32>(0, 1, 0), seed);
    let v110 = engine_cloud_cell_value(b + vec3<i32>(1, 1, 0), seed);
    let v001 = engine_cloud_cell_value(b + vec3<i32>(0, 0, 1), seed);
    let v101 = engine_cloud_cell_value(b + vec3<i32>(1, 0, 1), seed);
    let v011 = engine_cloud_cell_value(b + vec3<i32>(0, 1, 1), seed);
    let v111 = engine_cloud_cell_value(b + vec3<i32>(1, 1, 1), seed);
    let along_x = mix(mix(v100 - v000, v110 - v010, u.y), mix(v101 - v001, v111 - v011, u.y), u.z);
    let along_y = mix(mix(v010 - v000, v110 - v100, u.x), mix(v011 - v001, v111 - v101, u.x), u.z);
    let along_z = mix(mix(v001 - v000, v101 - v100, u.x), mix(v011 - v010, v111 - v110, u.x), u.y);
    return slope * vec3<f32>(along_x, along_y, along_z);
}

// The swirl at c in cells: the cross product of two noise gradients has no divergence.
fn engine_cloud_curl(c: vec3<f32>) -> vec3<f32> {
    let seed = engine_clouds.seed.x + ENGINE_CLOUD_CURL_SEED;
    return cross(engine_cloud_noise_gradient(c, seed), engine_cloud_noise_gradient(c, seed + 1u));
}

// The share `shaped` of the full density after fine noise ate into its thin parts.
fn engine_cloud_erode(shaped: f32, c: vec3<f32>) -> f32 {
    let seed = engine_clouds.seed.x + ENGINE_CLOUD_EROSION_SEED;
    let coarse = engine_cloud_noise(c * ENGINE_CLOUD_EROSION_FREQUENCY, seed);
    let fine = engine_cloud_noise(c * (2.0 * ENGINE_CLOUD_EROSION_FREQUENCY), seed + 1u);
    let eaten = engine_clouds.detail.y * (2.0 * coarse + fine) / 3.0;
    return clamp((shaped - eaten) / max(1.0 - eaten, 1.0e-3), 0.0, 1.0);
}

// One octave of the weather map: value noise that repeats after `period` cells, a power
// of two.
fn engine_cloud_weather_octave(p: vec2<f32>, period: i32, seed: u32) -> f32 {
    let base = floor(p);
    let f = p - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let mask = vec2<i32>(period - 1);
    let low = vec2<i32>(base) & mask;
    let high = (vec2<i32>(base) + vec2<i32>(1)) & mask;
    let near = mix(
        engine_cloud_cell_value(vec3<i32>(low.x, 0, low.y), seed),
        engine_cloud_cell_value(vec3<i32>(high.x, 0, low.y), seed),
        u.x,
    );
    let far = mix(
        engine_cloud_cell_value(vec3<i32>(low.x, 0, high.y), seed),
        engine_cloud_cell_value(vec3<i32>(high.x, 0, high.y), seed),
        u.x,
    );
    return mix(near, far, u.y);
}

// The weather at noise-space point c: 0 fair, 1 overcast.
fn engine_cloud_weather(c: vec3<f32>) -> f32 {
    let p = c.xz * engine_clouds.weather.w - engine_clouds.detail.zw;
    let period = i32(engine_clouds.seed.z);
    let seed = engine_clouds.seed.y;
    let coarse = engine_cloud_weather_octave(p, period, seed);
    let fine = engine_cloud_weather_octave(p * 2.0, period * 2, seed + 1u);
    return smoothstep(0.2, 0.8, (2.0 * coarse + fine) / 3.0);
}

// Extinction (1/m) at noise-space point c and y metres above the base.
fn engine_cloud_extinction(c: vec3<f32>, y: f32) -> f32 {
    var h = y / engine_clouds.layer.x;
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    var density = engine_clouds.density.x;
    var coverage = engine_clouds.density.y;
    if engine_clouds.weather.w > 0.0 {
        let overcast = engine_cloud_weather(c);
        let swing = 2.0 * overcast - 1.0;
        coverage = clamp(coverage * (1.0 + engine_clouds.weather.x * swing), 0.0, 1.0);
        density *= 1.0 + engine_clouds.weather.y * swing;
        let top = 1.0 - engine_clouds.weather.z * (1.0 - overcast);
        if h >= top {
            return 0.0;
        }
        h /= top;
    }
    let profile = smoothstep(0.0, ENGINE_CLOUD_PROFILE_RISE, h) * (1.0 - smoothstep(ENGINE_CLOUD_PROFILE_FALL, 1.0, h));
    var at = c;
    if engine_clouds.detail.x > 0.0 {
        at += engine_clouds.detail.x * engine_cloud_curl(c);
    }
    var n = 1.0;
    if engine_clouds.density.z > 0.0 {
        n = 1.0 + engine_clouds.density.z * (engine_cloud_fbm(at) - 1.0);
    }
    var shaped = clamp((n - (1.0 - coverage)) / max(coverage, 1.0e-3), 0.0, 1.0);
    if engine_clouds.detail.y > 0.0 && shaped > 0.0 {
        shaped = engine_cloud_erode(shaped, at);
    }
    return density * shaped * profile;
}

// Height above the base, `t` metres along a ray from height y0 with vertical
// cosine mu.
fn engine_cloud_height(y0: f32, mu: f32, t: f32) -> f32 {
    let radius = engine_clouds.planet.x;
    if radius <= 0.0 {
        return y0 + mu * t;
    }
    let u = y0 * (2.0 * radius + y0) + t * (2.0 * (radius + y0) * mu + t);
    return u / (sqrt(max(radius * radius + u, 0.0)) + radius);
}
