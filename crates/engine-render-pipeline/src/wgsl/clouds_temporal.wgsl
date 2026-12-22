// The passes of engine.clouds that march one ray per block of pixels
// (docs/rendering-clouds.md), composed after clouds.wgsl. CPU side: clouds/temporal.rs.
//
//   fs_low      marches the pixel of each block whose turn it is into a small target.
//   fs_resolve  builds the clouds of every pixel and puts them over the scene. The
//               marched pixel takes its own ray. Another one takes the clouds that the
//               last frame showed at the same place, or the marched rays around it, or,
//               where neither ends at the same geometry, a march of its own.
//
// "End" is where a ray stops: 0 when it holds no cloud layer, the distance in km when
// geometry cuts it short, minus the distance when it runs through the whole layer. Rays
// share their clouds only when their ends agree, so no cloud bleeds over an edge.
struct CloudTemporal {
    // Clip space of the last frame from a point relative to its camera, world axes.
    previous_clip: mat4x4<f32>,
    // xyz from this camera to the last one for a point that drifts with the wind (m),
    // w 1 when the last frame can be used.
    drift: vec4<f32>,
    // xyz the same for a point that stands still.
    shift: vec4<f32>,
    // xy marched pixel inside a block, z edge of a block in pixels.
    block: vec4<u32>,
}

@group(1) @binding(6) var<uniform> temporal: CloudTemporal;
// The output of fs_low.
@group(1) @binding(7) var low_clouds: texture_2d<f32>;
@group(1) @binding(8) var low_rays: texture_2d<f32>;
// The output of the last fs_resolve.
@group(1) @binding(9) var last_clouds: texture_2d<f32>;
@group(1) @binding(10) var last_ends: texture_2d<f32>;

// Relative difference of two ends that still count as the same.
const CLOUD_END_TOLERANCE: f32 = 0.05;
// Least weight of the usable texels that makes an interpolated value.
const CLOUD_MIN_WEIGHT: f32 = 0.01;
const CLOUD_KM: f32 = 1000.0;

struct CloudRay {
    dir: vec3<f32>,
    // Entry and exit of the layer (m); empty when y <= x.
    range: vec2<f32>,
    end: f32,
}

fn cloud_ray(pixel: vec2<i32>) -> CloudRay {
    let frag = vec2<f32>(pixel) + vec2<f32>(0.5);
    let depth = textureLoad(scene_depth, pixel, 0);
    var ray: CloudRay;
    ray.dir = scatter_view_direction(frag);
    ray.range = engine_cloud_interval(ray.dir.y, engine_clouds.layer.z);
    ray.end = -ray.range.y / CLOUD_KM;
    if depth < 1.0 {
        let scene = scatter_view_distance(frag, depth);
        if scene < ray.range.y {
            ray.range.y = scene;
            ray.end = scene / CLOUD_KM;
        }
    }
    if ray.range.y <= ray.range.x {
        ray.end = 0.0;
    }
    return ray;
}

// The pixel marched for a block; blocks at the right and bottom edge may be cut.
fn cloud_marched_pixel(block: vec2<i32>) -> vec2<i32> {
    let pixel = block * i32(temporal.block.z) + vec2<i32>(temporal.block.xy);
    return min(pixel, vec2<i32>(textureDimensions(scene_depth)) - vec2<i32>(1));
}

fn cloud_same_end(a: f32, b: f32) -> bool {
    if a < 0.0 && b < 0.0 {
        return true;
    }
    if a == 0.0 || b == 0.0 {
        return false;
    }
    return abs(abs(a) - abs(b)) <= CLOUD_END_TOLERANCE * max(abs(a), abs(b));
}

struct CloudLow {
    // rgb in-scatter, a transmittance.
    @location(0) clouds: vec4<f32>,
    // x distance of the cloud (km), y end of the ray.
    @location(1) ray: vec2<f32>,
}

@fragment fn fs_low(@builtin(position) frag: vec4<f32>) -> CloudLow {
    let ray = cloud_ray(cloud_marched_pixel(vec2<i32>(frag.xy)));
    var out: CloudLow;
    out.clouds = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    out.ray = vec2<f32>(0.0, ray.end);
    if ray.range.y > ray.range.x {
        let march = engine_cloud_march(ray.dir, ray.range, cloud_sun());
        out.clouds = vec4<f32>(march.inscatter, march.transmittance);
        out.ray.x = march.distance / CLOUD_KM;
    }
    return out;
}

// The clouds of the last frame around `uv` on rays that ended at `end`. A negative
// alpha means there are none.
fn cloud_last(uv: vec2<f32>, end: f32) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(last_clouds));
    let at = uv * vec2<f32>(size) - vec2<f32>(0.5);
    let first = vec2<i32>(floor(at));
    let f = at - floor(at);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2<i32>(i & 1, i >> 1u);
        let texel = clamp(first + corner, vec2<i32>(0), size - vec2<i32>(1));
        let share = mix(vec2<f32>(1.0) - f, f, vec2<f32>(corner));
        let weight = share.x * share.y;
        if weight > 0.0 && cloud_same_end(textureLoad(last_ends, texel, 0).x, end) {
            sum += weight * textureLoad(last_clouds, texel, 0);
            total += weight;
        }
    }
    if total < CLOUD_MIN_WEIGHT {
        return vec4<f32>(-1.0);
    }
    return sum / total;
}

// The clouds of `pixel`, whose ray crosses the layer: rgb in-scatter, a transmittance.
fn cloud_resolve(pixel: vec2<i32>, ray: CloudRay) -> vec4<f32> {
    let edge = i32(temporal.block.z);
    let block = pixel / edge;
    if all(cloud_marched_pixel(block) == pixel) {
        return textureLoad(low_clouds, block, 0);
    }
    // The marched rays around the pixel: their interpolation, and the range they span.
    let size = vec2<i32>(textureDimensions(low_clouds));
    let at = (vec2<f32>(pixel) - vec2<f32>(temporal.block.xy)) / f32(edge);
    let centre = vec2<i32>(round(at));
    var sum = vec4<f32>(0.0);
    var distance = 0.0;
    var total = 0.0;
    var lowest = vec4<f32>(ENGINE_CLOUD_MAX_RADIANCE);
    var highest = vec4<f32>(0.0);
    for (var i = 0; i < 9; i++) {
        let around = centre + vec2<i32>(i % 3 - 1, i / 3 - 1);
        let texel = clamp(around, vec2<i32>(0), size - vec2<i32>(1));
        let marched = textureLoad(low_rays, texel, 0).xy;
        if !cloud_same_end(marched.y, ray.end) {
            continue;
        }
        let clouds = textureLoad(low_clouds, texel, 0);
        lowest = min(lowest, clouds);
        highest = max(highest, clouds);
        let share = max(vec2<f32>(1.0) - abs(at - vec2<f32>(around)), vec2<f32>(0.0));
        let weight = share.x * share.y;
        sum += weight * clouds;
        distance += weight * marched.x;
        total += weight;
    }
    if total < CLOUD_MIN_WEIGHT {
        let march = engine_cloud_march(ray.dir, ray.range, cloud_sun());
        return vec4<f32>(march.inscatter, march.transmittance);
    }
    let interpolated = sum / total;
    if temporal.drift.w < 0.5 {
        return interpolated;
    }
    // Where the last frame showed this cloud.
    let cloud = ray.dir * (distance / total * CLOUD_KM);
    let clip = temporal.previous_clip * vec4<f32>(cloud + temporal.drift.xyz, 1.0);
    if clip.w <= 0.0 {
        return interpolated;
    }
    let uv = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return interpolated;
    }
    var end = ray.end;
    if end > 0.0 {
        end = length(ray.dir * (end * CLOUD_KM) + temporal.shift.xyz) / CLOUD_KM;
    }
    let last = cloud_last(uv, end);
    if last.a < 0.0 {
        return interpolated;
    }
    // Clouds and light change: keep the old value near what is marched now.
    let slack = 0.5 * (highest - lowest) + vec4<f32>(0.02 * highest.rgb, 0.02);
    return clamp(last, max(lowest - slack, vec4<f32>(0.0)), highest + slack);
}

struct CloudResolved {
    @location(0) scene: vec4<f32>,
    // The history of the next frame: the clouds and the end of their ray.
    @location(1) clouds: vec4<f32>,
    @location(2) end: f32,
}

@fragment fn fs_resolve(@builtin(position) frag: vec4<f32>) -> CloudResolved {
    let pixel = vec2<i32>(frag.xy);
    let ray = cloud_ray(pixel);
    var out: CloudResolved;
    out.scene = textureLoad(scene_color, pixel, 0);
    out.clouds = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    out.end = ray.end;
    if ray.range.y > ray.range.x {
        out.clouds = cloud_resolve(pixel, ray);
        out.scene = cloud_over(out.scene, out.clouds, ray.range.x);
    }
    return out;
}
