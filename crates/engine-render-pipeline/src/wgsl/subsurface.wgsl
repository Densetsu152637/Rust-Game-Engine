// Local planar approximation to a diffusion profile. Sample the light field
// in world space, never the composited scene or another object's material.
struct EngineDiffusion {
    tangent: vec3<f32>,
    bitangent: vec3<f32>,
    weight: vec3<f32>,
    transmission: vec3<f32>,
    tint: vec3<f32>,
    strength: vec3<f32>,
    samples: u32,
}

struct EngineLightPoint {
    surface: EngineSurface,
    world: vec3<f32>,
    v: vec3<f32>,
    shadows: bool,
    profile: EngineDiffusion,
}

fn engine_diffusion(n: vec3<f32>, scatter: vec4<f32>, tint: vec4<f32>, slab: f32) -> EngineDiffusion {
    var profile: EngineDiffusion;
    let radius = max(scatter.x, max(scatter.y, scatter.z));
    if radius <= 0.0 || dot(n, n) < 0.5 { return profile; }
    let axis = select(vec3<f32>(0,1,0), vec3<f32>(1,0,0), abs(n.y) > 0.9);
    let t = normalize(cross(n, axis));
    profile.tangent = t * radius;
    profile.bitangent = cross(n, t) * radius;
    // One cell per largest standard deviation. The 2-D Gaussian weights
    // at squared radii 1, 2, 4 are w, w*w and (w*w)^2 respectively.
    let sigma = max(scatter.rgb, vec3<f32>(0.000001));
    let ratio = vec3<f32>(radius) / sigma;
    profile.weight = exp(-0.5 * ratio * ratio);
    profile.strength = select(vec3<f32>(0.0), vec3<f32>(scatter.w), scatter.rgb > vec3<f32>(0.0));
    profile.tint = tint.rgb;
    profile.samples = u32(tint.w);
    if slab >= 0.0 {
        profile.transmission = exp(-vec3<f32>(slab) / sigma);
    }
    return profile;
}

// Atlas and cloud visibility vary across the sample footprint. Contact or
// traced visibility is only known on the actual receiver, so keep its mask.
fn engine_entry_light(light: EngineLight, point: EngineLightPoint, offset: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    let world = point.world + offset;
    let n = point.surface.normal;
    let incident = engine_light_incident(light, world, n, point.v);
    if !point.shadows || all(incident.irradiance <= vec3<f32>(0.0)) {
        return incident.irradiance;
    }
    var visibility = screen.x * engine_cloud_visibility(light, world);
    if screen.y <= 0.5 {
        visibility *= engine_shadow_map_visibility(light, world, n);
    }
    return incident.irradiance * visibility;
}

fn engine_diffuse_irradiance(light: EngineLight, point: EngineLightPoint, center: vec3<f32>, screen: vec2<f32>) -> vec3<f32> {
    let profile = point.profile;
    let t = profile.tangent;
    let b = profile.bitangent;
    var sum = center;
    var mass = vec3<f32>(1.0);
    var weight = profile.weight;
    // Opposite pairs cancel the first moment even on the four-tap tier.
    let axes = array<vec3<f32>, 6>(t, b, t+b, t-b, 2.0*t, 2.0*b);
    for (var i = 0u; i < profile.samples / 2u; i++) {
        if i == 2u || i == 4u { weight *= weight; }
        let a = engine_entry_light(light, point, axes[i], screen);
        let c = engine_entry_light(light, point, -axes[i], screen);
        sum += weight * (a + c);
        mass += 2.0 * weight;
    }
    let reflected = (vec3<f32>(1.0) - profile.transmission) * sum / mass;
    return mix(center, profile.tint * reflected, profile.strength);
}

// A backlight and the view may be antiparallel. The reflection half-vector
// then vanishes. Use dielectric exit Fresnel at the viewing angle instead.
fn engine_slab_radiance(light: EngineLight, point: EngineLightPoint, screen: vec2<f32>) -> vec3<f32> {
    let profile = point.profile;
    if !any(profile.transmission > vec3<f32>(0.0)) { return vec3<f32>(0.0); }
    var back = point;
    back.surface.normal = -point.surface.normal;
    let entry = engine_entry_light(light, back, vec3<f32>(0.0), screen);
    let nv = clamp(dot(point.surface.normal, point.v), 0.0, 1.0);
    let escape = 0.96 * (1.0 - pow(1.0 - nv, 5.0));
    let diffuse = point.surface.albedo * (1.0 - point.surface.metallic) / ENGINE_PI;
    return diffuse * escape * entry * profile.transmission * profile.strength * profile.tint;
}
