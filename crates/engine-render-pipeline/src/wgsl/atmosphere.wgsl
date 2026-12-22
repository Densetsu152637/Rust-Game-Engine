// The atmosphere medium, its geometry and the transmittance table lookups
// shared by every atmosphere pass (docs/rendering-atmosphere.md). CPU twins:
// atmosphere/model.rs and atmosphere/reference.rs.
//
// Self-contained apart from what each pass declares: `atmosphere` (uniform),
// `transmittance_lut` and `lut_sampler`, and the ATM_* and SUN_STEPS constants
// that `gpu::constants` injects.
//
// Heights. A point P with |P|^2 - R^2 = u has altitude u / (|P| + R), which
// avoids the |P| - R cancellation at planetary radii. A ray from altitude a
// with direction d has u(t) = a (2R + a) + 2 (R + a) d.y t + t^2.
//
// `p` below is dot(P, d) for a point P (from the planet centre) and a unit
// direction d: the radius times the vertical cosine.
struct Atmosphere {
    // rgb Rayleigh scattering at the ground (1/m), w scale height (m).
    rayleigh: vec4<f32>,
    // x Mie scattering, y Mie absorption (1/m), z scale height (m), w anisotropy g.
    mie: vec4<f32>,
    // rgb ozone absorption (1/m), w farthest scaled distance the aerial
    // volume covers (m).
    ozone: vec4<f32>,
    // x ozone layer centre, y ozone half width (m), z aerial distance scale,
    // w sun angular radius (radians).
    layer: vec4<f32>,
    // rgb ground albedo, w intensity multiplier.
    ground: vec4<f32>,
    // x planet radius, y atmosphere thickness, z camera altitude (m), w index of
    // the sun a sky-view table is rendered for.
    geometry: vec4<f32>,
    // One per directional light, in list order: rgb irradiance above the
    // atmosphere, w 1 when set; 0 reads the light itself instead.
    suns: array<vec4<f32>, ATM_MAX_SUNS>,
}

const ATM_PI: f32 = 3.14159265358979;

fn atm_height(u: f32) -> f32 {
    let planet = atmosphere.geometry.x;
    return u / (sqrt(max(planet * planet + u, 0.0)) + planet);
}

fn atm_rayleigh_density(h: f32) -> f32 {
    return exp(-h / atmosphere.rayleigh.w);
}

fn atm_mie_density(h: f32) -> f32 {
    return exp(-h / atmosphere.mie.z);
}

fn atm_ozone_density(h: f32) -> f32 {
    return max(0.0, 1.0 - abs(h - atmosphere.layer.x) / atmosphere.layer.y);
}

fn atm_extinction(h: f32) -> vec3<f32> {
    let hc = max(h, 0.0);
    return atmosphere.rayleigh.rgb * atm_rayleigh_density(hc)
        + vec3<f32>(atmosphere.mie.x + atmosphere.mie.y) * atm_mie_density(hc)
        + atmosphere.ozone.rgb * atm_ozone_density(hc);
}

// Integral of exp(-extinction t) over a step of length dt. The series keeps
// thin steps accurate where 1 - exp(-x) cancels in f32.
fn atm_step_integral(extinction: vec3<f32>, dt: f32) -> vec3<f32> {
    let x = extinction * dt;
    let exact = (vec3<f32>(1.0) - exp(-x)) / max(extinction, vec3<f32>(1.0e-12));
    return select(exact, dt * (vec3<f32>(1.0) - 0.5 * x), x < vec3<f32>(1.0e-3));
}

// Distance from altitude h (inside the shell) to its tangent horizon.
fn atm_horizon_distance(h: f32) -> f32 {
    return sqrt(max(h * (2.0 * atmosphere.geometry.x + h), 0.0));
}

// Distance from altitude h (inside the shell) to the top along a ray with p.
fn atm_exit_distance(h: f32, p: f32) -> f32 {
    let planet = atmosphere.geometry.x;
    let thick = atmosphere.geometry.y;
    let c = max((thick - h) * (2.0 * planet + thick + h), 0.0);
    let root = sqrt(p * p + c);
    if p > 0.0 {
        return c / (p + root);
    }
    return root - p;
}

// x: start, y: end of the atmosphere along a ray from altitude a with vertical
// cosine mu (y <= x: none); z: distance to the planet, or -1.
fn atm_interval(a: f32, mu: f32) -> vec3<f32> {
    let planet = atmosphere.geometry.x;
    let thick = atmosphere.geometry.y;
    let b = (planet + a) * mu;
    let disc = b * b + (thick - a) * (2.0 * planet + thick + a);
    var result = vec3<f32>(0.0, 0.0, -1.0);
    if disc < 0.0 {
        return result;
    }
    let root = sqrt(disc);
    result.x = max(-b - root, 0.0);
    result.y = -b + root;
    let disc_ground = b * b - a * (2.0 * planet + a);
    if b < 0.0 && disc_ground > 0.0 {
        // -b - sqrt(disc_ground) without the cancellation, which is worth half a
        // metre near the ground.
        result.z = max(a * (2.0 * planet + a) / (sqrt(disc_ground) - b), 0.0);
    }
    return result;
}

// Optical depth from altitude h to the top of the atmosphere along p,
// ignoring the planet. Integrated once per transmittance texel.
fn atm_optical_depth(h: f32, p: f32) -> vec3<f32> {
    let u = h * (2.0 * atmosphere.geometry.x + h);
    let exit = atm_exit_distance(h, p);
    var depth = vec3<f32>(0.0);
    var previous = 0.0;
    for (var i = 1u; i <= SUN_STEPS; i++) {
        let f = f32(i) / f32(SUN_STEPS);
        let edge = exit * f * f;
        let dt = edge - previous;
        let mid = previous + 0.5 * dt;
        previous = edge;
        depth += atm_extinction(atm_height(u + 2.0 * p * mid + mid * mid)) * dt;
    }
    return depth;
}

// Transmittance table axes (Bruneton 2017): y is the horizon distance over its
// largest value, x the exit distance between its smallest and largest value
// (x of the result: smallest, y: difference, positive for any valid shell).
fn atm_shell_distance() -> f32 {
    return atm_horizon_distance(atmosphere.geometry.y);
}

fn atm_exit_range(h: f32, horizon: f32) -> vec2<f32> {
    let planet = atmosphere.geometry.x;
    let thick = atmosphere.geometry.y;
    // shell - thick without cancellation.
    let excess = 2.0 * planet * thick / (atm_shell_distance() + thick);
    return vec2<f32>(thick - h, horizon + h + excess);
}

// uv addressing the texel centres of a table: 0 is the first texel, 1 the last.
fn atm_table_uv(x: vec2<f32>, size: vec2<f32>) -> vec2<f32> {
    return (clamp(x, vec2<f32>(0.0), vec2<f32>(1.0)) * (size - vec2<f32>(1.0)) + vec2<f32>(0.5)) / size;
}

// Transmittance from altitude h to space along p; the planet is ignored, so a
// ray below the horizon reads the horizon ray.
fn atm_transmittance(h: f32, p: f32) -> vec3<f32> {
    let hc = clamp(h, 0.0, atmosphere.geometry.y);
    let horizon = atm_horizon_distance(hc);
    let range = atm_exit_range(hc, horizon);
    let x = (atm_exit_distance(hc, max(p, -horizon)) - range.x) / range.y;
    let uv = atm_table_uv(vec2<f32>(x, horizon / atm_shell_distance()), ATM_TRANSMITTANCE_SIZE);
    return textureSampleLevel(transmittance_lut, lut_sampler, uv, 0.0).rgb;
}

// Transmittance toward the sun, zero where the planet blocks it.
fn atm_sun_transmittance(h: f32, ps: f32) -> vec3<f32> {
    let hc = clamp(h, 0.0, atmosphere.geometry.y);
    if ps < 0.0 && ps * ps > hc * (2.0 * atmosphere.geometry.x + hc) {
        return vec3<f32>(0.0);
    }
    return atm_transmittance(hc, ps);
}
