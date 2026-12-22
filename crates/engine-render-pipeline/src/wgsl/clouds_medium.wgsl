// The cloud layer shared by the passes of engine.clouds: its uniform, noise,
// extinction and shape (docs/rendering-clouds.md). CPU twin: clouds/model.rs.
//
// Self-contained apart from the CLOUD_* constants that clouds/mod.rs injects
// from the CPU reference. The extinction is
//   sigma_t = density * remap(mix(1, fbm(c), amount), coverage) * profile(h)
//
// Shape. The layer lies between two altitudes: a slab, or, with a planet, the
// shell between two spheres around the planet's centre, straight below the
// camera. A point `t` metres along a unit ray that starts `y0` metres above the
// base with vertical cosine `mu` has |P|^2 - r^2 = u, with r the radius of the
// base, and lies u / (|P| + r) above it: that avoids the cancellation of
// |P| - r at planetary radii.
struct Clouds {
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
    // x noise seed.
    seed: vec4<u32>,
    // x radius of the base of the layer (m, 0 = flat), y planet radius (m),
    // z altitude of the base above the planet (m), w sun angular radius.
    planet: vec4<f32>,
}

@group(1) @binding(0) var<uniform> clouds: Clouds;

// Hash of a lattice cell (wrapped to the noise period) to [0, 1).
fn cloud_cell_value(cell: vec3<i32>, seed: u32) -> f32 {
    let mask = i32(CLOUD_NOISE_MASK);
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
fn cloud_noise(c: vec3<f32>, seed: u32) -> f32 {
    let base = floor(c);
    let f = c - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let b = vec3<i32>(base);
    let x00 = mix(cloud_cell_value(b, seed), cloud_cell_value(b + vec3<i32>(1, 0, 0), seed), u.x);
    let x10 = mix(cloud_cell_value(b + vec3<i32>(0, 1, 0), seed), cloud_cell_value(b + vec3<i32>(1, 1, 0), seed), u.x);
    let x01 = mix(cloud_cell_value(b + vec3<i32>(0, 0, 1), seed), cloud_cell_value(b + vec3<i32>(1, 0, 1), seed), u.x);
    let x11 = mix(cloud_cell_value(b + vec3<i32>(0, 1, 1), seed), cloud_cell_value(b + vec3<i32>(1, 1, 1), seed), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// Normalised fractal noise in [0, 1].
fn cloud_fbm(c: vec3<f32>) -> f32 {
    let octaves = u32(clouds.steps.x);
    var sum = 0.0;
    var norm = 0.0;
    var amplitude = 1.0;
    var frequency = 1.0;
    for (var i = 0u; i < octaves; i++) {
        sum += amplitude * cloud_noise(c * frequency, clouds.seed.x + i);
        norm += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    return sum / norm;
}

// Extinction (1/m) at noise-space point c and y metres above the base.
fn cloud_extinction(c: vec3<f32>, y: f32) -> f32 {
    let h = y / clouds.layer.x;
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    let profile = smoothstep(0.0, CLOUD_PROFILE_RISE, h) * (1.0 - smoothstep(CLOUD_PROFILE_FALL, 1.0, h));
    var n = 1.0;
    if clouds.density.z > 0.0 {
        n = 1.0 + clouds.density.z * (cloud_fbm(c) - 1.0);
    }
    let coverage = clouds.density.y;
    let shaped = clamp((n - (1.0 - coverage)) / max(coverage, 1.0e-3), 0.0, 1.0);
    return clouds.density.x * shaped * profile;
}

// Height above the base, `t` metres along a ray from height y0 with vertical
// cosine mu.
fn cloud_height(y0: f32, mu: f32, t: f32) -> f32 {
    let radius = clouds.planet.x;
    if radius <= 0.0 {
        return y0 + mu * t;
    }
    let u = y0 * (2.0 * radius + y0) + t * (2.0 * (radius + y0) * mu + t);
    return u / (sqrt(max(radius * radius + u, 0.0)) + radius);
}

