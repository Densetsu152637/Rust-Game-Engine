// The fog medium shared by the fog pass (fog.wgsl) and the froxel pass
// (fog_froxel.wgsl): its uniform, height integral and noise. CPU twin:
// fog/model.rs.
//
// Needs the FOG_NOISE_MASK constant.
struct Fog {
    // rgb scattering albedo, w Cornette-Shanks anisotropy.
    albedo: vec4<f32>,
    // x density at the base height (1/m), y height falloff (1/m), z camera
    // height above the base (m), w distance integrated for sky pixels (m).
    medium: vec4<f32>,
    // x noise amount, y noise frequency (cells per metre), z distance marched
    // with noise (m), w step count.
    noise: vec4<f32>,
    // xyz camera position in noise space (cells, wrapped; wind already applied).
    origin: vec4<f32>,
    // x directional light intensity multiplier, y ambient intensity multiplier,
    // z distance covered by the froxel grid (m; 0 = no grid), w local light
    // intensity multiplier of the grid.
    lighting: vec4<f32>,
    // x noise seed, y noise octaves after the first.
    seed: vec4<u32>,
}

@group(1) @binding(0) var<uniform> fog: Fog;

const FOG_EXPONENT_LIMIT: f32 = 80.0;
// Largest optical depth of one segment: finite, and far past black.
const FOG_MAX_DEPTH: f32 = 1.0e30;

// Optical depth of density * exp(-falloff * h) along a segment that starts at
// height h0 above the base and spans `len` metres with vertical cosine dy:
// d * (e^e0 - e^e1) / (k dy), and the series of (1 - e^-x) / x for short x.
fn fog_height_depth(h0: f32, dy: f32, len: f32) -> f32 {
    let d = fog.medium.x;
    let k = fog.medium.y;
    let e0 = min(-k * h0, FOG_EXPONENT_LIMIT);
    let x = k * dy * len;
    if abs(x) < 0.01 {
        let f = 1.0 - x * (0.5 - x * (1.0 / 6.0 - x * (1.0 / 24.0 - x / 120.0)));
        return min(d * len * exp(e0) * f, FOG_MAX_DEPTH);
    }
    if e0 >= FOG_EXPONENT_LIMIT && x < 0.0 {
        // Descending from the clamped density: both ends sit at the limit, so
        // their difference would be zero. The density is constant instead.
        return min(d * len * exp(FOG_EXPONENT_LIMIT), FOG_MAX_DEPTH);
    }
    let e1 = min(e0 - x, FOG_EXPONENT_LIMIT);
    return clamp(d * (exp(e0) - exp(e1)) / (k * dy), 0.0, FOG_MAX_DEPTH);
}

// Hash of a lattice cell (wrapped to the noise period) to [0, 1).
fn fog_cell_value(cell: vec3<i32>, seed: u32) -> f32 {
    let mask = i32(FOG_NOISE_MASK);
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

// Value noise in [0, 1] with quintic interpolation; period FOG_NOISE_MASK + 1 cells.
fn fog_noise(c: vec3<f32>, seed: u32) -> f32 {
    let base = floor(c);
    let f = c - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let b = vec3<i32>(base);
    let x00 = mix(fog_cell_value(b, seed), fog_cell_value(b + vec3<i32>(1, 0, 0), seed), u.x);
    let x10 = mix(fog_cell_value(b + vec3<i32>(0, 1, 0), seed), fog_cell_value(b + vec3<i32>(1, 1, 0), seed), u.x);
    let x01 = mix(fog_cell_value(b + vec3<i32>(0, 0, 1), seed), fog_cell_value(b + vec3<i32>(1, 0, 1), seed), u.x);
    let x11 = mix(fog_cell_value(b + vec3<i32>(0, 1, 1), seed), fog_cell_value(b + vec3<i32>(1, 1, 1), seed), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// fog_noise summed over 1 + fog.seed.y octaves, each with twice the frequency,
// half the weight and the next seed of the one before, normalised to [0, 1].
// Doubling whole cells keeps the wrapped noise origin exact in every octave.
fn fog_fractal_noise(c: vec3<f32>) -> f32 {
    var sum = 0.0;
    var total = 0.0;
    var weight = 1.0;
    var frequency = 1.0;
    for (var octave = 0u; octave <= fog.seed.y; octave++) {
        sum += weight * fog_noise(c * frequency, fog.seed.x + octave);
        total += weight;
        weight *= 0.5;
        frequency *= 2.0;
    }
    return sum / total;
}

// Noise modulation of the extinction at `distance` metres along `dir`.
fn fog_modulation(dir: vec3<f32>, distance: f32) -> f32 {
    let n = fog_fractal_noise(fog.origin.xyz + dir * (distance * fog.noise.y));
    return 1.0 + fog.noise.x * (2.0 * n - 1.0);
}

// 1 - exp(-tau) without the cancellation of the difference for a short tau.
fn fog_opacity(tau: f32) -> f32 {
    if tau < 0.01 {
        return tau * (1.0 - tau * (0.5 - tau / 6.0));
    }
    return 1.0 - exp(-tau);
}
