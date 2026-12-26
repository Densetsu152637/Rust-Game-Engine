// The fog medium of engine::fog: its uniform, the height integral and the noise of
// the air, and the ray both are integrated along. CPU twin: fog/model.rs.
//
// Composed by fog::module_source after `#import engine::lighting` and
// `#import engine::scatter`, with the constants ENGINE_FOG_NOISE_MASK and
// ENGINE_FOG_MAX_VOLUMES and the clouds_*.wgsl files (clouds::surface_source).

// A box or ellipsoid of extra fog; std140, 80 bytes.
struct EngineFogVolume {
    // Rows of the affine transform from world space to the unit shape: the cube
    // |x|, |y|, |z| <= 1 or the unit ball.
    local_x: vec4<f32>,
    local_y: vec4<f32>,
    local_z: vec4<f32>,
    // rgb scattering albedo, w extinction (1/m) at the centre.
    medium: vec4<f32>,
    // x shape (0 box, 1 ellipsoid), y softness (0 uniform, 1 fades to the surface).
    shape: vec4<f32>,
}

struct EngineFog {
    // rgb scattering albedo, w Cornette-Shanks anisotropy.
    albedo: vec4<f32>,
    // x density at the base height (1/m), y height falloff (1/m), z camera
    // height above the base (m), w distance integrated for sky pixels (m).
    medium: vec4<f32>,
    // x noise amount, y noise frequency (cells per metre), z distance marched
    // with noise (m), w step count.
    noise: vec4<f32>,
    // xyz camera position in noise space (cells, wrapped; wind already applied).
    // w local light budget plus one, or zero for all lights.
    origin: vec4<f32>,
    // x directional light intensity multiplier, y ambient intensity multiplier,
    // z distance covered by the froxel grid (m; 0 = no grid), w local light
    // intensity multiplier of the grid.
    lighting: vec4<f32>,
    // x noise seed, y noise octaves after the first, z volume count, w 1 when the
    // camera is under water: the fog then exists only beyond the water surface.
    seed: vec4<u32>,
    volumes: array<EngineFogVolume, ENGINE_FOG_MAX_VOLUMES>,
    // The clouds of engine.clouds, for blended surfaces (clouds_surface.wgsl).
    clouds: EngineCloudSurface,
}

// All zero in a view without fog and clouds.
@group(0) @binding(16) var<uniform> engine_fog: EngineFog;
// The froxel grid of fog_froxel.wgsl from the end of engine.fog on, else a
// placeholder; only read when engine_fog.lighting.z > 0.
@group(0) @binding(17) var engine_fog_light: texture_3d<f32>;

const ENGINE_FOG_EXPONENT_LIMIT: f32 = 80.0;
// Largest optical depth of one segment: finite, and far past black.
const ENGINE_FOG_MAX_DEPTH: f32 = 1.0e30;
const ENGINE_FOG_MAX_RADIANCE: f32 = 60000.0;
// Distance within which a sky pixel sees fog volumes (m).
const ENGINE_FOG_SKY_REACH: f32 = 1.0e6;

// A ray through the fog.
struct EngineFogRay {
    // World position at distance zero.
    origin: vec3<f32>,
    // Unit direction.
    dir: vec3<f32>,
    // Start of the ray in the air's height and noise, relative to the camera. Zero
    // for view rays, also in orthographic views, whose air has one camera height.
    offset: vec3<f32>,
    // Metres integrated through the air.
    air: f32,
    // Metres integrated through the volumes; at least `air`.
    reach: f32,
}

// Optical depth of density * exp(-falloff * h) along a segment that starts at
// height h0 above the base and spans `len` metres with vertical cosine dy:
// d * (e^e0 - e^e1) / (k dy), and the series of (1 - e^-x) / x for short x.
fn engine_fog_height_depth(h0: f32, dy: f32, len: f32) -> f32 {
    let d = engine_fog.medium.x;
    let k = engine_fog.medium.y;
    let e0 = min(-k * h0, ENGINE_FOG_EXPONENT_LIMIT);
    let x = k * dy * len;
    if abs(x) < 0.01 {
        let f = 1.0 - x * (0.5 - x * (1.0 / 6.0 - x * (1.0 / 24.0 - x / 120.0)));
        return min(d * len * exp(e0) * f, ENGINE_FOG_MAX_DEPTH);
    }
    if e0 >= ENGINE_FOG_EXPONENT_LIMIT && x < 0.0 {
        // Descending from the clamped density: both ends sit at the limit, so
        // their difference would be zero. The density is constant instead.
        return min(d * len * exp(ENGINE_FOG_EXPONENT_LIMIT), ENGINE_FOG_MAX_DEPTH);
    }
    let e1 = min(e0 - x, ENGINE_FOG_EXPONENT_LIMIT);
    return clamp(d * (exp(e0) - exp(e1)) / (k * dy), 0.0, ENGINE_FOG_MAX_DEPTH);
}

// Hash of a lattice cell (wrapped to the noise period) to [0, 1).
fn engine_fog_cell_value(cell: vec3<i32>, seed: u32) -> f32 {
    let mask = i32(ENGINE_FOG_NOISE_MASK);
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

// Value noise in [0, 1] with quintic interpolation; period ENGINE_FOG_NOISE_MASK + 1 cells.
fn engine_fog_noise(c: vec3<f32>, seed: u32) -> f32 {
    let base = floor(c);
    let f = c - base;
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let b = vec3<i32>(base);
    let x00 = mix(engine_fog_cell_value(b, seed), engine_fog_cell_value(b + vec3<i32>(1, 0, 0), seed), u.x);
    let x10 = mix(engine_fog_cell_value(b + vec3<i32>(0, 1, 0), seed), engine_fog_cell_value(b + vec3<i32>(1, 1, 0), seed), u.x);
    let x01 = mix(engine_fog_cell_value(b + vec3<i32>(0, 0, 1), seed), engine_fog_cell_value(b + vec3<i32>(1, 0, 1), seed), u.x);
    let x11 = mix(engine_fog_cell_value(b + vec3<i32>(0, 1, 1), seed), engine_fog_cell_value(b + vec3<i32>(1, 1, 1), seed), u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

// engine_fog_noise summed over 1 + engine_fog.seed.y octaves, each with twice the
// frequency, half the weight and the next seed of the one before, normalised to
// [0, 1]. Doubling whole cells keeps the wrapped noise origin exact in every octave.
fn engine_fog_fractal_noise(c: vec3<f32>) -> f32 {
    var sum = 0.0;
    var total = 0.0;
    var weight = 1.0;
    var frequency = 1.0;
    for (var octave = 0u; octave <= engine_fog.seed.y; octave++) {
        sum += weight * engine_fog_noise(c * frequency, engine_fog.seed.x + octave);
        total += weight;
        weight *= 0.5;
        frequency *= 2.0;
    }
    return sum / total;
}

// Noise modulation of the air's extinction at `distance` metres along `ray`.
fn engine_fog_modulation(ray: EngineFogRay, distance: f32) -> f32 {
    let start = engine_fog.origin.xyz + ray.offset * engine_fog.noise.y;
    let n = engine_fog_fractal_noise(start + ray.dir * (distance * engine_fog.noise.y));
    return 1.0 + engine_fog.noise.x * (2.0 * n - 1.0);
}

// 1 - exp(-tau) without the cancellation of the difference for a short tau.
fn engine_fog_opacity(tau: f32) -> f32 {
    if tau < 0.01 {
        return tau * (1.0 - tau * (0.5 - tau / 6.0));
    }
    return 1.0 - exp(-tau);
}

// Height of the ray's start above the base of the air.
fn engine_fog_start_height(ray: EngineFogRay) -> f32 {
    return engine_fog.medium.z + ray.offset.y;
}

// Optical depth of the air along the ray (x) and over the part of it inside the
// froxel range (y): noise-modulated midpoint segments over the first `noise.z`
// metres, the analytic height integral beyond.
fn engine_fog_air_depth(ray: EngineFogRay) -> vec2<f32> {
    if engine_fog.medium.x <= 0.0 || ray.air <= 0.0 {
        return vec2<f32>(0.0);
    }
    let h0 = engine_fog_start_height(ray);
    let range = engine_fog.lighting.z;
    var tau = 0.0;
    var within = 0.0;
    var marched = 0.0;
    if engine_fog.noise.x > 0.0 {
        let steps = u32(engine_fog.noise.w);
        marched = min(ray.air, engine_fog.noise.z);
        let dt = marched / f32(steps);
        for (var i = 0u; i < steps; i++) {
            let start = f32(i) * dt;
            let segment = engine_fog_height_depth(h0 + ray.dir.y * start, ray.dir.y, dt) *
                engine_fog_modulation(ray, start + 0.5 * dt);
            tau += segment;
            within += segment * clamp((range - start) / dt, 0.0, 1.0);
        }
    }
    if ray.air > marched {
        let start = h0 + ray.dir.y * marched;
        tau += engine_fog_height_depth(start, ray.dir.y, ray.air - marched);
        if range > marched {
            within += engine_fog_height_depth(start, ray.dir.y, min(ray.air, range) - marched);
        }
    }
    return vec2<f32>(tau, within);
}

// Optical depth of the air between two distances along the ray, without the noise.
fn engine_fog_smooth_air_depth(ray: EngineFogRay, start: f32, end: f32) -> f32 {
    let last = min(end, ray.air);
    if engine_fog.medium.x <= 0.0 || last <= start {
        return 0.0;
    }
    let height = engine_fog_start_height(ray) + ray.dir.y * start;
    return engine_fog_height_depth(height, ray.dir.y, last - start);
}
