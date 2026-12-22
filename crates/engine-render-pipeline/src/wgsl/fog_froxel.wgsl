// The froxel grid of engine.fog: light scattered inside the fog, with shadows
// (docs/rendering-fog.md). One invocation marches one column of the grid front
// to back. Texel k of a column holds the opacity-weighted mean, over the ray
// from the camera to the end of slice k, of
//   rgb  phase-weighted light of every light except the sun (before albedo),
//   a    visibility of the sun (the first directional light).
// Means, unlike sums, let the fog pass keep its exact transmittance and its
// per-pixel sun phase: a constant light gives a constant texel.
//
// Composed after scatter.wgsl and fog_medium.wgsl with `#import engine::view`,
// `#import engine::lighting` and the FOG_NOISE_MASK constant.
@group(1) @binding(1) var froxels_out: texture_storage_3d<rgba16float, write>;

const FROXEL_MAX_LIGHT: f32 = 60000.0;
// Opacity below which a ray counts as still clear.
const FROXEL_MIN_WEIGHT: f32 = 1.0e-30;

struct FroxelRay {
    // World position at distance zero, and unit direction.
    origin: vec3<f32>,
    dir: vec3<f32>,
}

// The ray through render pixel `frag`, parametrised by the distance the fog
// pass uses: from the camera (perspective) or along the view axis (orthographic).
fn froxel_ray(frag: vec2<f32>) -> FroxelRay {
    var ray: FroxelRay;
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
    return ray;
}

// Light scattered toward the camera by `light` at `world`, without the albedo:
// irradiance x shadow x phase. `radius` is half the froxel size; point and spot
// lights closer than that are treated as that far away, so a light inside a
// froxel does not blow it up.
fn froxel_scatter(light: EngineLight, world: vec3<f32>, dir: vec3<f32>, radius: f32) -> vec3<f32> {
    var toward = light.direction;
    var softness = 1.0;
    if light.kind != ENGINE_LIGHT_DIRECTIONAL {
        let to_light = light.position - world;
        let square = dot(to_light, to_light);
        toward = to_light / max(sqrt(square), 0.000001);
        if light.kind != ENGINE_LIGHT_AREA {
            softness = square / max(max(square, radius * radius), 1.0e-12);
        }
    }
    // A receiver that faces the light: the cosine is one.
    let incident = engine_light_incident(light, world, toward, toward);
    if all(incident.irradiance <= vec3<f32>(0.0)) {
        return vec3<f32>(0.0);
    }
    let visibility = engine_light_visibility(light, world, vec3<f32>(0.0));
    let phase = scatter_cornette_shanks(dot(dir, incident.l), fog.albedo.w);
    return incident.irradiance * (softness * visibility * phase);
}

// The texel value of one froxel by itself (see the top of the file).
fn froxel_light(frag: vec2<f32>, world: vec3<f32>, dir: vec3<f32>, radius: f32) -> vec4<f32> {
    var sum = vec3<f32>(0.0);
    var sun_visibility = 1.0;
    let directional = engine_lights.counts.y;
    if directional > 0u {
        sun_visibility = engine_light_visibility(engine_lights.lights[0], world, vec3<f32>(0.0));
    }
    if fog.lighting.x > 0.0 {
        for (var i = 1u; i < directional; i++) {
            sum += fog.lighting.x * froxel_scatter(engine_lights.lights[i], world, dir, radius);
        }
    }
    if fog.lighting.w > 0.0 {
        if engine_clusters.params.x == 1u {
            for (var i = directional; i < engine_lights.counts.x; i++) {
                sum += fog.lighting.w * froxel_scatter(engine_lights.lights[i], world, dir, radius);
            }
        } else {
            let cluster = engine_cluster_index(frag, engine_view_depth(world));
            let count = engine_clusters.counts[cluster];
            let first = cluster * engine_clusters.dims.w;
            for (var i = 0u; i < count; i++) {
                let light = engine_lights.lights[engine_cluster_lights[first + i]];
                sum += fog.lighting.w * froxel_scatter(light, world, dir, radius);
            }
        }
    }
    return vec4<f32>(min(sum, vec3<f32>(FROXEL_MAX_LIGHT)), sun_visibility);
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let dims = textureDimensions(froxels_out);
    if any(id.xy >= dims.xy) {
        return;
    }
    let tile = engine_view.render_size.xy / vec2<f32>(dims.xy);
    let frag = (vec2<f32>(id.xy) + vec2<f32>(0.5)) * tile;
    let ray = froxel_ray(frag);
    let corner = froxel_ray(frag + 0.5 * tile);
    var mean = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    var depth = 0.0;
    var weights = 0.0;
    var start = 0.0;
    for (var k = 0u; k < dims.z; k++) {
        // Slice ends grow quadratically: fine near the camera, no near plane.
        let u = f32(k + 1u) / f32(dims.z);
        let end = fog.lighting.z * u * u;
        let span = end - start;
        let middle = start + 0.5 * span;
        var tau = fog_height_depth(fog.medium.z + ray.dir.y * start, ray.dir.y, span);
        if fog.noise.x > 0.0 && middle < fog.noise.z {
            tau *= fog_modulation(ray.dir, middle);
        }
        let weight = exp(-depth) * fog_opacity(tau);
        weights += weight;
        // The first froxel with any fog replaces the empty mean before it.
        let blend = select(1.0, weight / max(weights, FROXEL_MIN_WEIGHT), weights > FROXEL_MIN_WEIGHT);
        // Fog behind opaque fog adds nothing: skip its lights.
        if blend > 0.0 {
            let world = ray.origin + ray.dir * middle;
            let side = length(corner.origin + corner.dir * middle - world);
            let light = froxel_light(frag, world, ray.dir, length(vec2<f32>(side, 0.5 * span)));
            mean += (light - mean) * blend;
        }
        depth += tau;
        start = end;
        textureStore(froxels_out, vec3<i32>(vec3<u32>(id.xy, k)), mean);
    }
}
