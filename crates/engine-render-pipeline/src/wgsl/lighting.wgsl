// engine::lighting - direct lighting from the engine's light list: the
// clustered light lookup, windowed inverse-square falloff, spot cones,
// rectangular area lights, the metallic-roughness BRDF and shadow filtering
// (cascades, cube faces, PCF and PCSS, the shadow of the clouds).
// engine::material imports it; a material calls engine_direct_lighting (or the
// lower-level functions).
// Every function here is safe in non-uniform control flow (no derivatives).
#import engine::view
#import engine::brdf
#import engine::light_contribution

// One light's incident light at a point, before the BRDF.
struct EngineIncident {
    // Unit direction toward the light (an area light's representative point).
    l: vec3<f32>,
    // Irradiance in shading units (colour x intensity x falloff x cosine),
    // without shadows.
    irradiance: vec3<f32>,
}

// Positive distance in front of the camera (the cluster slice coordinate).
fn engine_view_depth(world: vec3<f32>) -> f32 {
    return -(engine_view.view_from_world * vec4<f32>(world, 1.0)).z;
}

// Spot cone factor: 1 inside the inner cone, smoothstep to 0 at the outer.
fn engine_spot_factor(light: EngineLight, l: vec3<f32>) -> f32 {
    return smoothstep(light.params.y, light.params.x, dot(-l, light.direction));
}

// Exact irradiance factor of an area light's rectangle (luminance 1) at
// `world` with normal `n`: the Lambertian polygon integral over the part of
// the rectangle above the surface's horizon.
fn engine_area_form_factor(light: EngineLight, world: vec3<f32>, n: vec3<f32>) -> f32 {
    if light.params.z < 0.5 && dot(world - light.position, light.direction) <= 0.0 {
        return 0.0;
    }
    let right = light.tangent * light.params.x;
    let up = cross(light.direction, light.tangent) * light.params.y;
    let center = light.position - world;
    var corners = array<vec3<f32>, 4>(
        center - right - up,
        center + right - up,
        center + right + up,
        center - right + up,
    );
    var clipped: array<vec3<f32>, 5>;
    var count = 0u;
    for (var i = 0u; i < 4u; i++) {
        let a = corners[i];
        let b = corners[(i + 1u) % 4u];
        let da = dot(a, n);
        let db = dot(b, n);
        if da > 0.0 {
            clipped[count] = a;
            count++;
        }
        if (da > 0.0) != (db > 0.0) {
            clipped[count] = a + (b - a) * (da / (da - db));
            count++;
        }
    }
    if count < 3u {
        return 0.0;
    }
    var sum = 0.0;
    for (var i = 0u; i < count; i++) {
        let a = normalize(clipped[i]);
        let b = normalize(clipped[(i + 1u) % count]);
        let c = cross(a, b);
        let s = length(c);
        let theta = acos(clamp(dot(a, b), -1.0, 1.0));
        sum += dot(c, n) * select(theta / s, 1.0, s < 0.000001);
    }
    return 0.5 * abs(sum);
}

// The point of an area light's rectangle closest to the ray `world + t r`
// (the representative point of its specular highlight).
fn engine_area_point(light: EngineLight, world: vec3<f32>, r: vec3<f32>) -> vec3<f32> {
    let denominator = dot(r, light.direction);
    var p = light.position;
    if abs(denominator) > 0.0001 {
        let t = dot(light.position - world, light.direction) / denominator;
        if t > 0.0 {
            p = world + r * t;
        }
    }
    let bitangent = cross(light.direction, light.tangent);
    let d = p - light.position;
    let u = clamp(dot(d, light.tangent), -light.params.x, light.params.x);
    let v = clamp(dot(d, bitangent), -light.params.y, light.params.y);
    return light.position + light.tangent * u + bitangent * v;
}

// Incident light of `light` at `world` (normal `n`, view direction `v`).
fn engine_light_incident(light: EngineLight, world: vec3<f32>, n: vec3<f32>, v: vec3<f32>) -> EngineIncident {
    var incident: EngineIncident;
    let radiance = light.color * light.intensity;
    if light.kind == ENGINE_LIGHT_DIRECTIONAL {
        incident.l = light.direction;
        incident.irradiance = radiance * max(dot(n, light.direction), 0.0);
        return incident;
    }
    let to_light = light.position - world;
    let distance = length(to_light);
    if light.kind == ENGINE_LIGHT_AREA {
        let r = reflect(-v, n);
        let toward = engine_area_point(light, world, r) - world;
        incident.l = toward / max(length(toward), 0.000001);
        incident.irradiance = radiance * engine_area_form_factor(light, world, n) *
            engine_range_window(distance, light.range);
        return incident;
    }
    incident.l = to_light / max(distance, 0.000001);
    var scale = max(dot(n, incident.l), 0.0) * engine_distance_falloff(distance, light.range);
    if light.kind == ENGINE_LIGHT_SPOT {
        scale *= engine_spot_factor(light, incident.l);
    }
    incident.irradiance = radiance * scale;
    return incident;
}

// ------------------------------------------------------------- shadows

fn engine_shadow_linear(shadow: EngineShadow, raw: f32) -> f32 {
    let near = shadow.range.x;
    let far = shadow.range.y;
    if shadow.bias.w > 0.5 {
        return near * far / (far - raw * (far - near));
    }
    return near + raw * (far - near);
}

fn engine_shadow_raw(shadow: EngineShadow, linear: f32) -> f32 {
    let near = shadow.range.x;
    let far = shadow.range.y;
    if shadow.bias.w > 0.5 {
        return far * (linear - near) / (linear * (far - near));
    }
    return (linear - near) / (far - near);
}

// Sample i of an n-point Vogel (golden angle) disk of radius 1.
fn engine_vogel(i: u32, n: u32) -> vec2<f32> {
    let radius = sqrt((f32(i) + 0.5) / f32(n));
    let angle = f32(i) * 2.39996323;
    return radius * vec2<f32>(cos(angle), sin(angle));
}

struct EngineShadowTexel {
    uv: vec2<f32>,
    lo: vec2<f32>,
    hi: vec2<f32>,
    texel: f32,
    layer: i32,
}

fn engine_shadow_compare(t: EngineShadowTexel, offset: vec2<f32>, reference: f32) -> f32 {
    let uv = clamp(t.uv + offset * t.texel, t.lo, t.hi);
    return textureSampleCompareLevel(engine_shadow_atlas, engine_shadow_sampler, uv, t.layer, reference);
}

// Visibility (0 shadowed .. 1 lit) of `world` (normal `n`) in one shadow
// view. Points outside the view are lit.
fn engine_shadow_view_visibility(index: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let shadow = engine_shadows[index];
    let perspective = shadow.bias.w > 0.5;
    let p0 = shadow.clip_from_world * vec4<f32>(world, 1.0);
    let axis = select(engine_shadow_linear(shadow, p0.z / p0.w), p0.w, perspective);
    let world_texel = select(shadow.bias.z, shadow.bias.z * max(axis, shadow.range.x), perspective);
    let p = shadow.clip_from_world * vec4<f32>(world + n * (shadow.bias.y * world_texel), 1.0);
    if p.w <= 0.0 {
        return 1.0;
    }
    let ndc = p.xyz / p.w;
    let local_uv = ndc.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if any(local_uv < vec2<f32>(0.0)) || any(local_uv > vec2<f32>(1.0)) || ndc.z > 1.0 {
        return 1.0;
    }
    let receiver = engine_shadow_linear(shadow, max(ndc.z, 0.0)) - shadow.bias.x * world_texel;
    let reference = engine_shadow_raw(shadow, max(receiver, shadow.range.x + 0.000001));
    let page = f32(textureDimensions(engine_shadow_atlas).x);
    var t: EngineShadowTexel;
    t.texel = 1.0 / page;
    t.uv = shadow.rect.xy + local_uv * shadow.rect.z;
    t.lo = shadow.rect.xy + vec2<f32>(0.5 * t.texel);
    t.hi = shadow.rect.xy + vec2<f32>(shadow.rect.z - 0.5 * t.texel);
    t.layer = i32(shadow.rect.w);
    let mode = u32(shadow.sampling.x);
    if mode == 0u {
        return engine_shadow_compare(t, vec2<f32>(0.0), reference);
    }
    if mode == 1u {
        let radius = i32(shadow.sampling.y);
        var sum = 0.0;
        for (var y = -radius; y <= radius; y++) {
            for (var x = -radius; x <= radius; x++) {
                sum += engine_shadow_compare(t, vec2<f32>(f32(x), f32(y)), reference);
            }
        }
        let taps = f32((2 * radius + 1) * (2 * radius + 1));
        return sum / taps;
    }
    // PCSS: blocker search, penumbra estimate, variable-radius filter.
    let size = shadow.sampling.z;
    let max_radius = shadow.sampling.w;
    var search: f32;
    if perspective {
        search = size * (receiver - shadow.range.x) / (receiver * shadow.range.x) / shadow.bias.z;
    } else {
        search = tan(0.5 * size) * (receiver - shadow.range.x) / shadow.bias.z;
    }
    search = clamp(search, 1.0, max_radius);
    var blockers = 0.0;
    var blocker_sum = 0.0;
    let dims = vec2<f32>(textureDimensions(engine_shadow_atlas));
    for (var i = 0u; i < 16u; i++) {
        let uv = clamp(t.uv + engine_vogel(i, 16u) * search * t.texel, t.lo, t.hi);
        let stored = engine_shadow_linear(shadow, textureLoad(engine_shadow_atlas, vec2<i32>(uv * dims), t.layer, 0));
        if stored < receiver {
            blockers += 1.0;
            blocker_sum += stored;
        }
    }
    if blockers < 0.5 {
        return 1.0;
    }
    let blocker = max(blocker_sum / blockers, shadow.range.x + 0.000001);
    var penumbra: f32;
    if perspective {
        penumbra = size * (receiver - blocker) / blocker / (shadow.bias.z * receiver);
    } else {
        penumbra = tan(0.5 * size) * (receiver - blocker) / shadow.bias.z;
    }
    let radius = clamp(penumbra, 1.0, max_radius);
    var sum = 0.0;
    for (var i = 0u; i < 32u; i++) {
        sum += engine_shadow_compare(t, engine_vogel(i, 32u) * radius, reference);
    }
    return sum / 32.0;
}

// Cascade (0-based) of a shadowed directional `light` covering `world`, or
// -1 (not directional, unshadowed, or beyond the last cascade).
fn engine_cascade_index(light: EngineLight, world: vec3<f32>) -> i32 {
    if light.kind != ENGINE_LIGHT_DIRECTIONAL || light.shadow_index < 0 {
        return -1;
    }
    let depth = engine_view_depth(world);
    let count = u32(light.params.x);
    for (var i = 0u; i < count; i++) {
        if depth <= engine_shadows[u32(light.shadow_index) + i].range.w {
            return i32(i);
        }
    }
    return -1;
}

// Cube face (EngineShadow offset) of `direction` from a point/area light:
// +X, -X, +Y, -Y, +Z, -Z by major axis.
fn engine_cube_face(direction: vec3<f32>) -> u32 {
    let a = abs(direction);
    if a.x >= a.y && a.x >= a.z {
        return select(1u, 0u, direction.x > 0.0);
    }
    if a.y >= a.z {
        return select(3u, 2u, direction.y > 0.0);
    }
    return select(5u, 4u, direction.z > 0.0);
}

// Fraction of `light` the clouds of the view let through to `world`
// (docs/rendering-clouds.md): below 1 only for the sun, the first directional
// light, while engine.clouds.shadows runs. The map holds, along the line toward
// the sun through each texel, the depth where the clouds begin, their mean
// extinction and their optical depth, so points inside the layer get the part of
// it above them. Beyond the map the sun is unshadowed.
fn engine_cloud_visibility(light: EngineLight, world: vec3<f32>) -> f32 {
    let strength = engine_sky.cloud_sun.w;
    if strength <= 0.0 || light.kind != ENGINE_LIGHT_DIRECTIONAL
        || any(light.direction != engine_lights.lights[0].direction) {
        return 1.0;
    }
    let offset = world - engine_camera_position();
    let uv = vec2<f32>(
        dot(offset, engine_sky.cloud_right.xyz) + engine_sky.cloud_right.w,
        dot(offset, engine_sky.cloud_up.xyz) + engine_sky.cloud_up.w,
    );
    let edge = max(abs(uv.x - 0.5), abs(uv.y - 0.5));
    if edge >= 0.5 {
        return 1.0;
    }
    let map = textureSampleLevel(engine_cloud_shadow_map, engine_sky_sampler, uv, 0.0);
    let below = max(map.x - dot(offset, engine_sky.cloud_sun.xyz), 0.0);
    let blocked = 1.0 - exp(-min(map.z, map.y * below));
    return 1.0 - strength * (1.0 - smoothstep(0.45, 0.5, edge)) * blocked;
}

// Fraction of `light` reaching `world` (normal `n`): 1 without a shadow.
fn engine_light_visibility(light: EngineLight, world: vec3<f32>, n: vec3<f32>) -> f32 {
    return engine_shadow_map_visibility(light, world, n) * engine_cloud_visibility(light, world);
}

// Fraction of `light` reaching `world` (normal `n`) past the shadow casters in
// the shadow atlas.
fn engine_shadow_map_visibility(light: EngineLight, world: vec3<f32>, n: vec3<f32>) -> f32 {
    if light.shadow_index < 0 {
        return 1.0;
    }
    let base = u32(light.shadow_index);
    if light.kind == ENGINE_LIGHT_SPOT {
        return engine_shadow_view_visibility(base, world, n);
    }
    if light.kind != ENGINE_LIGHT_DIRECTIONAL {
        return engine_shadow_view_visibility(base + engine_cube_face(world - light.position), world, n);
    }
    let cascade = engine_cascade_index(light, world);
    if cascade < 0 {
        return 1.0;
    }
    let index = base + u32(cascade);
    var visibility = engine_shadow_view_visibility(index, world, n);
    let blend = light.params.y;
    let split = engine_shadows[index].range;
    let start = split.w - blend * (split.w - split.z);
    let depth = engine_view_depth(world);
    if blend > 0.0 && depth > start {
        var next = 1.0;
        if u32(cascade) + 1u < u32(light.params.x) {
            next = engine_shadow_view_visibility(index + 1u, world, n);
        }
        visibility = mix(visibility, next, clamp((depth - start) / max(split.w - start, 0.000001), 0.0, 1.0));
    }
    return visibility;
}

// Outgoing radiance from one light (BRDF x irradiance x shadow), as
// engine_light_contribution with a screen-space visibility `screen`
// (x visibility, y 1 = replace the shadow-map visibility, 0 = multiply it).
fn engine_light_contribution_screen(light: EngineLight, surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, receive_shadows: bool, screen: vec2<f32>) -> vec3<f32> {
    var local: EngineDiffusion;
    return engine_light_at(light, EngineLightPoint(surface, world, v, receive_shadows, local), screen);
}

fn engine_light_at(light: EngineLight, point: EngineLightPoint, screen: vec2<f32>) -> vec3<f32> {
    let surface = point.surface;
    let world = point.world;
    let v = point.v;
    let receive_shadows = point.shadows;
    let incident = engine_light_incident(light, world, surface.normal, v);
    if point.profile.samples == 0u && all(incident.irradiance <= vec3<f32>(0.0)) {
        return vec3<f32>(0.0);
    }
    var visibility = 1.0;
    if receive_shadows {
        if screen.y > 0.5 {
            // Traced against the geometry of the scene, which has no clouds.
            visibility = screen.x * engine_cloud_visibility(light, world);
        } else {
            visibility = engine_light_visibility(light, world, surface.normal) * screen.x;
        }
    }
    let brdf = engine_brdf(surface, v, incident.l);
    var specular = brdf.specular;
    if light.kind == ENGINE_LIGHT_AREA {
        // Representative-point energy normalisation (widened lobe).
        let alpha = max(surface.roughness, 0.045) * max(surface.roughness, 0.045);
        let radius = sqrt(4.0 * light.params.x * light.params.y / ENGINE_PI);
        let wide = clamp(alpha + radius / (2.0 * max(length(light.position - world), 0.0001)), 0.0, 1.0);
        specular *= (alpha / wide) * (alpha / wide);
    }
    if point.profile.samples > 0u {
        let diffuse = engine_diffuse_irradiance(light, point, incident.irradiance * visibility, screen);
        return brdf.diffuse * diffuse + specular * incident.irradiance * visibility
            + engine_slab_radiance(light, point, screen);
    }
    return (brdf.diffuse + specular) * incident.irradiance * visibility;
}

// --------------------------------------------------------- clustering

// Cluster of a fragment at render pixel `frag` (top-left origin) and view
// depth `depth`.
fn engine_cluster_index(frag: vec2<f32>, depth: f32) -> u32 {
    let dims = engine_clusters.dims;
    let tile = engine_clusters.tile;
    let slicing = engine_clusters.depth;
    let x = min(u32(max(frag.x, 0.0) * tile.x), dims.x - 1u);
    let y = min(u32(max(frag.y, 0.0) * tile.y), dims.y - 1u);
    let slice = log(max(depth, slicing.x)) * slicing.z + slicing.w;
    let z = u32(clamp(slice, 0.0, f32(dims.z - 1u)));
    return x + dims.x * (y + dims.y * z);
}

// -------------------------------------------------------------- decals

// What engine.decals.material left for the opaque surface of each render pixel
// (docs/rendering-decals.md); a 1x1 placeholder without it. Layer 0: rgb the
// world normal of the decals times its weight, a the weight of the surface's own
// normal. Layer 1: r and a the same for the roughness.
@group(0) @binding(15) var engine_decal_material: texture_2d_array<f32>;

// `surface` with the normal and roughness of the decals on render pixel `frag`,
// unchanged where there are none. For opaque surfaces: the texel belongs to the
// surface in the depth prepass, not to a blended one in front of it.
fn engine_decal_surface(surface: EngineSurface, frag: vec2<f32>) -> EngineSurface {
    let texel = engine_screen_texel(frag, textureDimensions(engine_decal_material));
    let normal = textureLoad(engine_decal_material, texel, 0, 0);
    let roughness = textureLoad(engine_decal_material, texel, 1, 0);
    var decorated = surface;
    if normal.a < 1.0 {
        let mixed = surface.normal * normal.a + normal.rgb;
        if length(mixed) > 0.000001 { decorated.normal = normalize(mixed); }
    }
    if roughness.a < 1.0 {
        decorated.roughness = surface.roughness * roughness.a + roughness.r;
    }
    return decorated;
}

// Direct lighting of every light affecting `world`: directional lights,
// then the local lights of the fragment's cluster (or every local light
// when clustering is off). `frag` is the fragment's @builtin(position).xy.
fn engine_direct_lighting(surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, frag: vec2<f32>, receive_shadows: bool) -> vec3<f32> {
    return engine_direct_lighting_with_sun(surface, world, v, frag, receive_shadows, 1.0);
}

// engine_direct_lighting with a further visibility of the sun, the first directional light:
// the shadow of the sun is multiplied with `sun`, such as engine_sun_contact, unless the
// screen visibility replaces it. The other lights are unchanged.
fn engine_direct_lighting_with_sun(surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, frag: vec2<f32>, receive_shadows: bool, sun: f32) -> vec3<f32> {
    var local: EngineDiffusion;
    return engine_direct_at(EngineLightPoint(surface, world, v, receive_shadows, local), frag, sun);
}

fn engine_direct_at(point: EngineLightPoint, frag: vec2<f32>, sun: f32) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    let unmasked = vec2<f32>(1.0, 0.0);
    let directional = engine_lights.counts.y;
    if directional > 0u {
        // The first directional light (the sun) takes the screen visibility.
        var screen = engine_screen_shadow_at(frag).xy;
        screen.x *= select(sun, 1.0, screen.y > 0.5);
        sum += engine_light_at(engine_lights.lights[0], point, screen);
    }
    for (var i = 1u; i < directional; i++) {
        sum += engine_light_at(engine_lights.lights[i], point, unmasked);
    }
    if engine_clusters.params.x == 1u {
        for (var i = directional; i < engine_lights.counts.x; i++) {
            sum += engine_light_at(engine_lights.lights[i], point, unmasked);
        }
        return sum;
    }
    let cluster = engine_cluster_index(frag, engine_view_depth(point.world));
    let count = engine_clusters.counts[cluster];
    let first = cluster * engine_clusters.dims.w;
    for (var i = 0u; i < count; i++) {
        let light = engine_lights.lights[engine_cluster_lights[first + i]];
        sum += engine_light_at(light, point, unmasked);
    }
    return sum;
}

// ------------------------------------------------------------------ sky

// What the atmosphere and the clouds give lit and blended surfaces of the view
// (docs/rendering-atmosphere.md, docs/rendering-clouds.md); zero without them.
struct EngineSky {
    // x 1 when the sky lights surfaces.
    environment: vec4<f32>,
    // x 1 when aerial perspective is available, y distance scale, z farthest
    // scaled distance covered (metres).
    aerial: vec4<f32>,
    // With aerial perspective: x planet radius, y camera altitude (metres).
    planet: vec4<f32>,
    // The clouds' shadow map: dot(xyz, offset from the camera) + w is u.
    cloud_right: vec4<f32>,
    // The same for v.
    cloud_up: vec4<f32>,
    // xyz direction toward the sun over the depth unit of the map; w strength of
    // the shadow, 0 without one.
    cloud_sun: vec4<f32>,
}

@group(0) @binding(11) var<uniform> engine_sky: EngineSky;
// Slices of ENGINE_SKY_EDGE^2 texels. First ENGINE_SKY_AERIAL_SLICES of light
// scattered between the camera and the end of slice k, over the screen, and as
// many of the transmittance there. Then octahedral maps of the sky around the
// camera: ENGINE_SKY_ROUGHNESS_SLICES of radiance prefiltered for roughness 0 to
// 1 and one of the cosine-weighted mean radiance (irradiance / pi).
@group(0) @binding(12) var engine_sky_volume: texture_3d<f32>;
// Linear, clamped.
@group(0) @binding(13) var engine_sky_sampler: sampler;
// Written by clouds_shadow.wgsl, which describes its channels.
@group(0) @binding(14) var engine_cloud_shadow_map: texture_2d<f32>;

const ENGINE_SKY_EDGE: f32 = 64.0;
// Texels along an octahedral map, from the first of its slice. Odd, so the folds of
// the octahedron (its axes and the horizon) lie on texel centres: a fold between
// two texels is cut off by the filtering, which reads a low sky several % wrong.
const ENGINE_SKY_MAP_EDGE: f32 = 63.0;
const ENGINE_SKY_AERIAL_SLICES: f32 = 32.0;
const ENGINE_SKY_ROUGHNESS_SLICES: f32 = 5.0;
const ENGINE_SKY_SLICES: f32 = 70.0;

// uv addressing the centres of the first `edge` texels of a slice: 0 is the first
// texel, 1 the last.
fn engine_sky_uv(position: vec2<f32>, edge: f32) -> vec2<f32> {
    let inside = clamp(position, vec2<f32>(0.0), vec2<f32>(1.0));
    return (inside * (edge - 1.0) + vec2<f32>(0.5)) / ENGINE_SKY_EDGE;
}

fn engine_sky_texel(uv: vec2<f32>, slice: f32) -> vec3<f32> {
    let uvw = vec3<f32>(uv, (slice + 0.5) / ENGINE_SKY_SLICES);
    return textureSampleLevel(engine_sky_volume, engine_sky_sampler, uvw, 0.0).rgb;
}

// Octahedral position (0 to 1) of a direction, world up at the centre.
fn engine_sky_octahedral(dir: vec3<f32>) -> vec2<f32> {
    let p = dir / max(abs(dir.x) + abs(dir.y) + abs(dir.z), 0.000001);
    let sides = select(vec2<f32>(-1.0), vec2<f32>(1.0), p.xz >= vec2<f32>(0.0));
    let folded = (vec2<f32>(1.0) - abs(p.zx)) * sides;
    return select(p.xz, folded, p.y < 0.0) * 0.5 + vec2<f32>(0.5);
}

// uv of a direction in the octahedral maps.
fn engine_sky_map_uv(dir: vec3<f32>) -> vec2<f32> {
    return engine_sky_uv(engine_sky_octahedral(dir), ENGINE_SKY_MAP_EDGE);
}

// Unit direction of an octahedral position; inverse of engine_sky_octahedral.
fn engine_sky_direction(position: vec2<f32>) -> vec3<f32> {
    let p = position * 2.0 - vec2<f32>(1.0);
    let height = 1.0 - abs(p.x) - abs(p.y);
    // On the horizon, rounding must not decide between the sky and the planet.
    let y = select(height, 0.0, abs(height) < 0.000001);
    let sides = select(vec2<f32>(-1.0), vec2<f32>(1.0), p >= vec2<f32>(0.0));
    let folded = (vec2<f32>(1.0) - abs(p.yx)) * sides;
    let h = select(p, folded, y < 0.0);
    return normalize(vec3<f32>(h.x, y, h.y));
}

// Sky radiance around `dir` for a surface roughness. Without the sun disk:
// the directional light is its reflection.
fn engine_sky_reflection(dir: vec3<f32>, roughness: f32) -> vec3<f32> {
    let level = clamp(roughness, 0.0, 1.0) * (ENGINE_SKY_ROUGHNESS_SLICES - 1.0);
    return engine_sky_texel(engine_sky_map_uv(dir), 2.0 * ENGINE_SKY_AERIAL_SLICES + level);
}

// Incident diffuse sky radiance (irradiance / pi) on a surface facing `n`.
fn engine_sky_irradiance(n: vec3<f32>) -> vec3<f32> {
    return engine_sky_texel(engine_sky_map_uv(n), ENGINE_SKY_SLICES - 1.0);
}

// Analytic split-sum environment BRDF (Karis), as in engine.ssr.
fn engine_environment_brdf(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let r = roughness * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    // The fit dips below zero at roughness 1, facing the viewer.
    return max(f0 * ab.x + vec3<f32>(ab.y), vec3<f32>(0.0));
}

// Diffuse light of the sky reflected by a surface; zero without an atmosphere.
fn engine_sky_diffuse_light(surface: EngineSurface, v: vec3<f32>) -> vec3<f32> {
    if engine_sky.environment.x < 0.5 {
        return vec3<f32>(0.0);
    }
    let f0 = mix(vec3<f32>(0.04), surface.albedo, surface.metallic);
    let n_dot_v = clamp(dot(surface.normal, v), 0.0, 1.0);
    let grazing = max(vec3<f32>(1.0 - surface.roughness), f0);
    let fresnel = f0 + (grazing - f0) * pow(1.0 - n_dot_v, 5.0);
    return surface.albedo * (1.0 - surface.metallic) * (vec3<f32>(1.0) - fresnel)
        * engine_sky_irradiance(surface.normal);
}

// Specular light of the sky reflected by a surface; zero without an atmosphere.
fn engine_sky_specular_light(surface: EngineSurface, v: vec3<f32>) -> vec3<f32> {
    if engine_sky.environment.x < 0.5 {
        return vec3<f32>(0.0);
    }
    let f0 = mix(vec3<f32>(0.04), surface.albedo, surface.metallic);
    let n_dot_v = clamp(dot(surface.normal, v), 0.0, 1.0);
    return engine_sky_reflection(reflect(-v, surface.normal), surface.roughness)
        * engine_environment_brdf(f0, surface.roughness, n_dot_v);
}

// Distance at which a ray from the camera with vertical cosine `mu` meets the
// planet, as atm_interval's z; beyond any scene without a hit or from altitude 0,
// where geometry may lie below the surface.
fn engine_sky_planet_distance(mu: f32) -> f32 {
    let altitude = engine_sky.planet.y;
    let b = (engine_sky.planet.x + altitude) * mu;
    let c = altitude * (2.0 * engine_sky.planet.x + altitude);
    let disc = b * b - c;
    if altitude <= 0.0 || b >= 0.0 || disc <= 0.0 {
        return 1.0e30;
    }
    return c / (sqrt(disc) - b);
}

// `color` of a surface at `world` seen through the air in front of it. For
// blended surfaces, before their alpha: opaque ones get it from the
// engine.atmosphere.aerial pass. `frag` is the fragment's @builtin(position).xy.
// Returns `color` without aerial perspective.
fn engine_aerial_perspective(color: vec3<f32>, world: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    if engine_sky.aerial.x < 0.5 {
        return color;
    }
    let offset = world - engine_camera_position();
    var reach = length(offset);
    var mu = offset.y / max(reach, 0.000001);
    if engine_view.clip_from_view[3][3] > 0.5 {
        reach = engine_view_depth(world);
        mu = -normalize(engine_view.world_from_view[2].xyz).y;
    }
    // The scaled path ends at the planet, as in engine.atmosphere.aerial. The
    // volume itself runs on, so its columns interpolate across the horizon.
    let path = min(reach * engine_sky.aerial.y, engine_sky_planet_distance(mu));
    // Slice k ends at the share ((k + 1) / slices)^2 of the covered distance.
    let share = clamp(path / engine_sky.aerial.z, 0.0, 1.0);
    let slices = ENGINE_SKY_AERIAL_SLICES;
    let index = min(floor(sqrt(share) * slices), slices - 1.0);
    let uv = engine_sky_uv(frag * engine_view.render_size.zw, ENGINE_SKY_EDGE);
    var near_light = vec3<f32>(0.0);
    var near_clear = vec3<f32>(1.0);
    if index > 0.5 {
        near_light = engine_sky_texel(uv, index - 1.0);
        near_clear = engine_sky_texel(uv, slices + index - 1.0);
    }
    let far_light = engine_sky_texel(uv, index);
    let far_clear = engine_sky_texel(uv, slices + index);
    // Inside a slice: exponential extinction and a constant source.
    let along = clamp((share * slices * slices - index * index) / (2.0 * index + 1.0), 0.0, 1.0);
    let ratio = clamp(far_clear / max(near_clear, vec3<f32>(0.000001)), vec3<f32>(0.000001), vec3<f32>(1.0));
    let kept = pow(ratio, vec3<f32>(along));
    let filled = select(
        (vec3<f32>(1.0) - kept) / max(vec3<f32>(1.0) - ratio, vec3<f32>(0.01)),
        vec3<f32>(along),
        ratio > vec3<f32>(0.99),
    );
    return color * near_clear * kept + mix(near_light, far_light, filled);
}

// Ambient / indirect lighting of a surface at render pixel `frag`: the
// diffuse term (constant ambient, or the screen indirect radiance where
// present) times the screen ambient occlusion, plus screen reflections for
// surfaces at or below the reflection roughness cutoff (Schlick Fresnel with
// roughness, faded towards the cutoff). With the neutral screen-lighting
// placeholders this is albedo x (1 - metallic) x ambient.
fn engine_resolve_indirect_lighting(surface: EngineSurface, v: vec3<f32>, frag: vec2<f32>, base_diffuse: vec3<f32>, base_specular: vec3<f32>) -> vec3<f32> {
    let ao = engine_screen_ao_at(frag).x;
    let gi = engine_screen_indirect_at(frag);
    var diffuse = base_diffuse;
    if gi.a >= 0.5 {
        diffuse = surface.albedo * (1.0 - surface.metallic) * gi.rgb;
    }
    var specular = base_specular;
    let reflection = engine_screen_reflection_at(frag);
    if reflection.a >= 0.0 && surface.roughness <= reflection.a {
        let n_dot_v = clamp(dot(surface.normal, v), 0.0, 1.0);
        let f0 = mix(vec3<f32>(0.04), surface.albedo, surface.metallic);
        let grazing = max(vec3<f32>(1.0 - surface.roughness), f0);
        let fresnel = f0 + (grazing - f0) * pow(1.0 - n_dot_v, 5.0);
        var fade = 1.0;
        if reflection.a > 0.0 {
            fade = 1.0 - surface.roughness / reflection.a;
        }
        specular = mix(base_specular, reflection.rgb * fresnel, fade);
    }
    return diffuse * ao + specular;
}

// Generic ambient/sky/screen helper retained for feature and custom shader
// users. Without an atmosphere the sky terms are zero.
fn engine_indirect_lighting(surface: EngineSurface, v: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    return engine_resolve_indirect_lighting(surface, v, frag,
        surface.albedo * (1.0-surface.metallic) * engine_ambient() + engine_sky_diffuse_light(surface, v),
        engine_sky_specular_light(surface, v));
}
