// The fog volumes of engine::fog: boxes and ellipsoids whose extinction adds to the
// air's. CPU twin: fog/volume.rs. Composed after fog_medium.wgsl.

// Nodes and weights of the four-point Gauss-Legendre rule on -1..1: exact up to
// degree 7, and a volume's density along a ray has degree 6 at most.
const ENGINE_FOG_NODES: vec4<f32> = vec4<f32>(-0.8611363115940526, -0.3399810435848563, 0.3399810435848563, 0.8611363115940526);
const ENGINE_FOG_WEIGHTS: vec4<f32> = vec4<f32>(0.3478548451374538, 0.6521451548625461, 0.6521451548625461, 0.3478548451374538);
// Stands in for a zero direction component, so that slab distances stay finite.
const ENGINE_FOG_MIN_SLOPE: f32 = 1.0e-20;

fn engine_fog_volume_count() -> u32 {
    return min(engine_fog.seed.z, ENGINE_FOG_MAX_VOLUMES);
}

// The ray in the unit space of a volume.
struct EngineFogLocalRay {
    origin: vec3<f32>,
    dir: vec3<f32>,
}

fn engine_fog_local_ray(index: u32, ray: EngineFogRay) -> EngineFogLocalRay {
    let x = engine_fog.volumes[index].local_x;
    let y = engine_fog.volumes[index].local_y;
    let z = engine_fog.volumes[index].local_z;
    let origin = vec4<f32>(ray.origin, 1.0);
    var local: EngineFogLocalRay;
    local.origin = vec3<f32>(dot(x, origin), dot(y, origin), dot(z, origin));
    local.dir = vec3<f32>(dot(x.xyz, ray.dir), dot(y.xyz, ray.dir), dot(z.xyz, ray.dir));
    return local;
}

fn engine_fog_is_box(index: u32) -> bool {
    return engine_fog.volumes[index].shape.x < 0.5;
}

// Distances at which the ray enters and leaves a volume, within 0..reach; equal
// when it misses.
fn engine_fog_volume_span(index: u32, local: EngineFogLocalRay, reach: f32) -> vec2<f32> {
    var enter = 0.0;
    var leave = reach;
    if engine_fog_is_box(index) {
        let flat_axis = abs(local.dir) < vec3<f32>(ENGINE_FOG_MIN_SLOPE);
        let slope = select(local.dir, vec3<f32>(ENGINE_FOG_MIN_SLOPE), flat_axis);
        let a = (vec3<f32>(-1.0) - local.origin) / slope;
        let b = (vec3<f32>(1.0) - local.origin) / slope;
        let first = min(a, b);
        let last = max(a, b);
        enter = max(enter, max(first.x, max(first.y, first.z)));
        leave = min(leave, min(last.x, min(last.y, last.z)));
    } else {
        // From the point closest to the centre, which stays exact far away.
        let square = max(dot(local.dir, local.dir), ENGINE_FOG_MIN_SLOPE);
        let closest = -dot(local.origin, local.dir) / square;
        let nearest = local.origin + local.dir * closest;
        let inside = 1.0 - dot(nearest, nearest);
        if inside <= 0.0 {
            return vec2<f32>(0.0);
        }
        let chord = sqrt(inside / square);
        enter = max(enter, closest - chord);
        leave = min(leave, closest + chord);
    }
    if leave <= enter {
        return vec2<f32>(0.0);
    }
    return vec2<f32>(enter, leave);
}

// Optical depth of a volume between two distances along the ray.
fn engine_fog_volume_depth(index: u32, ray: EngineFogRay, start: f32, end: f32) -> f32 {
    let local = engine_fog_local_ray(index, ray);
    let span = engine_fog_volume_span(index, local, ray.reach);
    let first = max(start, span.x);
    let last = min(end, span.y);
    if last <= first {
        return 0.0;
    }
    let softness = engine_fog.volumes[index].shape.y;
    var mean = 1.0;
    if softness > 0.0 {
        let half_length = 0.5 * (last - first);
        let t = vec4<f32>(first + half_length) + half_length * ENGINE_FOG_NODES;
        let x = vec4<f32>(local.origin.x) + local.dir.x * t;
        let y = vec4<f32>(local.origin.y) + local.dir.y * t;
        let z = vec4<f32>(local.origin.z) + local.dir.z * t;
        let one = vec4<f32>(1.0);
        var profile = one - (x * x + y * y + z * z);
        if engine_fog_is_box(index) {
            profile = max(one - x * x, vec4<f32>(0.0)) * max(one - y * y, vec4<f32>(0.0)) * max(one - z * z, vec4<f32>(0.0));
        }
        let soft = 0.5 * dot(max(profile, vec4<f32>(0.0)), ENGINE_FOG_WEIGHTS);
        mean = mix(1.0, soft, softness);
    }
    return min(engine_fog.volumes[index].medium.w * mean * (last - first), ENGINE_FOG_MAX_DEPTH);
}

// Optical depth of every volume between two distances along the ray.
fn engine_fog_volumes_depth(ray: EngineFogRay, start: f32, end: f32) -> f32 {
    var tau = 0.0;
    for (var i = 0u; i < engine_fog_volume_count(); i++) {
        tau += engine_fog_volume_depth(i, ray, start, end);
    }
    return tau;
}

// The first distance after `start` at which the ray enters or leaves a volume, or
// the end of the ray.
fn engine_fog_next_border(ray: EngineFogRay, start: f32) -> f32 {
    var next = ray.reach;
    for (var i = 0u; i < engine_fog_volume_count(); i++) {
        let span = engine_fog_volume_span(i, engine_fog_local_ray(i, ray), ray.reach);
        if span.x > start {
            next = min(next, span.x);
        }
        if span.y > start {
            next = min(next, span.y);
        }
    }
    return next;
}

// Albedo of the light the ray collects: the mean of the media along it, weighted by
// the opacity each adds to what is in front of it. Between two borders the media
// count as evenly mixed, and the air as free of noise.
fn engine_fog_mean_albedo(ray: EngineFogRay) -> vec3<f32> {
    let count = engine_fog_volume_count();
    if count == 0u {
        return engine_fog.albedo.rgb;
    }
    var sum = vec3<f32>(0.0);
    var weights = 0.0;
    var before = 0.0;
    var start = 0.0;
    for (var segment = 0u; segment <= 2u * count && start < ray.reach; segment++) {
        let end = engine_fog_next_border(ray, start);
        var tau = engine_fog_smooth_air_depth(ray, start, end);
        var tint = engine_fog.albedo.rgb * tau;
        for (var i = 0u; i < count; i++) {
            let depth = engine_fog_volume_depth(i, ray, start, end);
            tau += depth;
            tint += engine_fog.volumes[i].medium.rgb * depth;
        }
        if tau > 0.0 {
            let weight = exp(-before) * engine_fog_opacity(tau);
            sum += tint / tau * weight;
            weights += weight;
        }
        before += tau;
        start = end;
    }
    if weights <= 0.0 {
        return engine_fog.albedo.rgb;
    }
    return sum / weights;
}
