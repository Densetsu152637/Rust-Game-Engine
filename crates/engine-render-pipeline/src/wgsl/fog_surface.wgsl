// Fog seen by surfaces (engine::fog): the terms of `color * a + rgb` along view rays
// and along any other path. Composed after fog_medium.wgsl and fog_volumes.wgsl.
//
// engine.fog applies the view rays of opaque and sky pixels itself. Blended surfaces
// call engine_surface_fog, water uses engine_media_in_front_of and engine_fog_path, and
// engine.ssr fogs the reflected ray with engine_fog_path. The engine_media functions and
// engine_surface_fog include the clouds of the view, which lie behind the fog as
// engine.fog comes after engine.clouds.

// Terms that leave a colour unchanged.
const ENGINE_FOG_CLEAR: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);

// Whether the view has any fog.
fn engine_fog_exists() -> bool {
    return engine_fog.medium.x > 0.0 || engine_fog.seed.z > 0u;
}

// Whether the camera is under water, with the fog only beyond the water surface.
fn engine_fog_is_beyond_water() -> bool {
    return engine_fog_exists() && engine_fog.seed.w != 0u;
}

// Whether the camera is in the fog's medium.
fn engine_fog_reaches_camera() -> bool {
    return engine_fog_exists() && engine_fog.seed.w == 0u;
}

// The ray through render pixel `frag`, parametrised by the distance of
// scatter_view_distance: from the camera (perspective) or along the view axis
// (orthographic).
fn engine_fog_view_ray(frag: vec2<f32>, air: f32, reach: f32) -> EngineFogRay {
    var ray: EngineFogRay;
    ray.dir = scatter_view_direction(frag);
    ray.origin = engine_view.world_from_view[3].xyz;
    if engine_view.clip_from_view[3][3] > 0.5 {
        let ndc = vec2<f32>(
            frag.x * engine_view.render_size.z * 2.0 - 1.0,
            1.0 - frag.y * engine_view.render_size.w * 2.0,
        );
        let p = engine_view.view_from_clip * vec4<f32>(ndc, 0.0, 1.0);
        ray.origin = (engine_view.world_from_view * vec4<f32>(p.xy / p.w, 0.0, 1.0)).xyz;
    }
    ray.offset = vec3<f32>(0.0);
    ray.air = air;
    ray.reach = reach;
    return ray;
}

// Metres of a ray to the sky through the air (x) and the volumes (y).
fn engine_fog_sky_reach() -> vec2<f32> {
    let air = engine_fog.medium.w;
    return vec2<f32>(air, select(air, max(air, ENGINE_FOG_SKY_REACH), engine_fog.seed.z > 0u));
}

// The view ray through `frag` to the opaque surface at `depth`, or to the sky.
fn engine_fog_depth_ray(frag: vec2<f32>, depth: f32) -> EngineFogRay {
    if depth < 1.0 {
        let distance = scatter_view_distance(frag, depth);
        return engine_fog_view_ray(frag, distance, distance);
    }
    let sky = engine_fog_sky_reach();
    return engine_fog_view_ray(frag, sky.x, sky.y);
}

// Mean light along a view ray, weighted by opacity: rgb light of every light but
// the sun, a visibility of the sun. `depths` are the optical depths of the ray and
// of its part inside the grid. The part beyond the grid sees an unshadowed sun and
// nothing else.
fn engine_fog_froxel_light(ray: EngineFogRay, frag: vec2<f32>, depths: vec2<f32>, grid: texture_3d<f32>, grid_sampler: sampler) -> vec4<f32> {
    let range = engine_fog.lighting.z;
    if range <= 0.0 {
        return ENGINE_FOG_CLEAR;
    }
    // Texel k holds the mean up to the end of slice k, at range * ((k + 1) / n)^2.
    let slices = f32(textureDimensions(grid).z);
    let w = sqrt(clamp(ray.reach / range, 0.0, 1.0)) - 0.5 / slices;
    let mean = textureSampleLevel(grid, grid_sampler, vec3<f32>(frag * engine_view.render_size.zw, w), 0.0);
    let total = engine_fog_opacity(depths.x);
    if ray.reach <= range || total <= 0.0 {
        return mean;
    }
    return ENGINE_FOG_CLEAR + (mean - ENGINE_FOG_CLEAR) * min(engine_fog_opacity(depths.y) / total, 1.0);
}

// Light scattered into the ray per unit of opacity. `light` is
// engine_fog_froxel_light, or ENGINE_FOG_CLEAR for an unshadowed sun alone.
fn engine_fog_source(ray: EngineFogRay, light: vec4<f32>) -> vec3<f32> {
    var source = engine_view.ambient.rgb * engine_fog.lighting.y + light.rgb;
    var sun = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    if scatter_sun(&sun, &irradiance) {
        source += irradiance * (light.a * engine_fog.lighting.x * scatter_cornette_shanks(dot(ray.dir, sun), engine_fog.albedo.w));
    }
    return min(engine_fog_mean_albedo(ray) * source, vec3<f32>(ENGINE_FOG_MAX_RADIANCE));
}

// Optical depth of the whole ray (x) and of its part inside the froxel range (y).
fn engine_fog_depths(ray: EngineFogRay) -> vec2<f32> {
    let range = min(engine_fog.lighting.z, ray.reach);
    return engine_fog_air_depth(ray) + vec2<f32>(
        engine_fog_volumes_depth(ray, 0.0, ray.reach),
        engine_fog_volumes_depth(ray, 0.0, range),
    );
}

// In-scatter (rgb) and transmittance (a) of a view ray, with the lights of `grid`.
fn engine_fog_view_terms(ray: EngineFogRay, frag: vec2<f32>, grid: texture_3d<f32>, grid_sampler: sampler) -> vec4<f32> {
    let depths = engine_fog_depths(ray);
    let transmittance = exp(-depths.x);
    let light = engine_fog_froxel_light(ray, frag, depths, grid, grid_sampler);
    return vec4<f32>(engine_fog_source(ray, light) * (1.0 - transmittance), transmittance);
}

// In-scatter (rgb) and transmittance (a) between the camera and what the opaque
// passes left at `frag` with scene depth `depth`; what engine.fog applied there.
fn engine_fog_in_front_of_scene(frag: vec2<f32>, depth: f32) -> vec4<f32> {
    if !engine_fog_reaches_camera() {
        return ENGINE_FOG_CLEAR;
    }
    return engine_fog_view_terms(engine_fog_depth_ray(frag, depth), frag, engine_fog_light, engine_sky_sampler);
}

// Distance from the camera to `world`, as scatter_view_distance measures it.
fn engine_fog_distance_to(world: vec3<f32>) -> f32 {
    if engine_view.clip_from_view[3][3] > 0.5 {
        return engine_view_depth(world);
    }
    return length(world - engine_view.world_from_view[3].xyz);
}

// In-scatter (rgb) and transmittance (a) of the fog between the camera and a surface
// point `world` drawn at render pixel `frag`.
fn engine_fog_in_front_of(world: vec3<f32>, frag: vec2<f32>) -> vec4<f32> {
    if !engine_fog_reaches_camera() {
        return ENGINE_FOG_CLEAR;
    }
    let distance = engine_fog_distance_to(world);
    let ray = engine_fog_view_ray(frag, distance, distance);
    return engine_fog_view_terms(ray, frag, engine_fog_light, engine_sky_sampler);
}

// `clouds` seen through `fog`, both in-scatter (rgb) and transmittance (a).
fn engine_clouds_behind_fog(clouds: vec4<f32>, fog: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(clouds.rgb * fog.a + fog.rgb, clouds.a * fog.a);
}

// engine_fog_in_front_of with the clouds in front of the point.
fn engine_media_in_front_of(world: vec3<f32>, frag: vec2<f32>) -> vec4<f32> {
    let clouds = engine_clouds_in_front(frag, engine_fog_distance_to(world));
    return engine_clouds_behind_fog(clouds, engine_fog_in_front_of(world, frag));
}

// engine_fog_in_front_of_scene with the clouds that engine.clouds put there.
fn engine_media_in_front_of_scene(frag: vec2<f32>, depth: f32) -> vec4<f32> {
    var reach = engine_fog.clouds.medium.layer.z;
    if depth < 1.0 {
        reach = min(reach, scatter_view_distance(frag, depth));
    }
    let clouds = engine_clouds_in_front(frag, reach);
    return engine_clouds_behind_fog(clouds, engine_fog_in_front_of_scene(frag, depth));
}

// `color` of a blended surface at `world` seen through the fog and the clouds in front of
// it, before its alpha. `frag` is the fragment's @builtin(position).xy. Returns `color`
// without either.
fn engine_surface_fog(color: vec3<f32>, world: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    let media = engine_media_in_front_of(world, frag);
    return color * media.a + media.rgb;
}

// In-scatter (rgb) and transmittance (a) from `start` along unit `dir`: `reach.x`
// metres of air and `reach.y` metres of volumes. The froxel grid covers view rays
// only, so this path sees an unshadowed sun and no local light.
fn engine_fog_path(start: vec3<f32>, dir: vec3<f32>, reach: vec2<f32>) -> vec4<f32> {
    if !engine_fog_exists() {
        return ENGINE_FOG_CLEAR;
    }
    var ray: EngineFogRay;
    ray.origin = start;
    ray.dir = dir;
    ray.offset = start - engine_view.world_from_view[3].xyz;
    ray.air = reach.x;
    ray.reach = reach.y;
    let transmittance = exp(-engine_fog_depths(ray).x);
    return vec4<f32>(engine_fog_source(ray, ENGINE_FOG_CLEAR) * (1.0 - transmittance), transmittance);
}
