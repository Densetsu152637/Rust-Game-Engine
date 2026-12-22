// engine.clouds.shadows: the shadow map of the cloud layer
// (docs/rendering-clouds.md), read by engine_cloud_visibility in lighting.wgsl.
//
// Each texel is a line along the sun's direction, on a square grid across it
// that is centred near the camera. With t the distance along the line toward
// the sun from the plane through the camera, in units of shadow.up.w metres:
//   x  t at which sunlight enters the first cloud,
//   y  mean extinction between there and the last cloud, per unit of t,
//   z  optical depth of the whole layer.
//
// Composed after clouds_medium.wgsl and the CLOUD_SHADOW_* constants.
struct CloudShadow {
    // Unit axes of the grid. right.w: half its width (m), up.w: the depth unit (m).
    right: vec4<f32>,
    up: vec4<f32>,
    // xyz centre of the grid relative to the camera (m).
    centre: vec4<f32>,
    // xyz direction toward the sun; its y is positive.
    sun: vec4<f32>,
}

@group(1) @binding(0) var<uniform> engine_clouds: EngineClouds;
@group(1) @binding(1) var<uniform> shadow: CloudShadow;
@group(1) @binding(2) var shadow_out: texture_storage_2d<rgba16float, write>;

// Largest value stored; rgba16float holds 65504.
const SHADOW_MAX: f32 = 60000.0;

// Height above the base, t metres along the line through `o` (relative to the
// camera and across the sun's direction).
fn shadow_height(o: vec3<f32>, t: f32) -> f32 {
    let height = engine_clouds.layer.y;
    let radius = engine_clouds.planet.x;
    if radius <= 0.0 {
        return height + o.y + shadow.sun.y * t;
    }
    let r = radius + height;
    let u = height * (2.0 * radius + height) + 2.0 * r * o.y + dot(o, o) + t * (2.0 * r * shadow.sun.y + t);
    return u / (sqrt(max(radius * radius + u, 0.0)) + radius);
}

// x: t at the base, y: t at the top of the layer, on the sun's side of the
// planet (y <= x: the line misses the layer).
fn shadow_span(o: vec3<f32>) -> vec2<f32> {
    let height = engine_clouds.layer.y;
    let thickness = engine_clouds.layer.x;
    let radius = engine_clouds.planet.x;
    if radius <= 0.0 {
        return (vec2<f32>(0.0, thickness) - vec2<f32>(height + o.y)) / shadow.sun.y;
    }
    let r = radius + height;
    let b = r * shadow.sun.y;
    let base = height * (2.0 * radius + height) + 2.0 * r * o.y + dot(o, o);
    let top = base - thickness * (2.0 * radius + thickness);
    if b * b <= top {
        return vec2<f32>(0.0, 0.0);
    }
    let end = -top / (b + sqrt(b * b - top));
    // A line that never dips below the base starts where it is closest.
    if b * b <= base {
        return vec2<f32>(-b, end);
    }
    return vec2<f32>(-base / (b + sqrt(b * b - base)), end);
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<f32>(textureDimensions(shadow_out));
    let p = ((vec2<f32>(id.xy) + vec2<f32>(0.5)) / size * 2.0 - vec2<f32>(1.0)) * shadow.right.w;
    let o = shadow.centre.xyz + shadow.right.xyz * p.x + shadow.up.xyz * p.y;
    let span = shadow_span(o);
    let dt = max(span.y - span.x, 0.0) / f32(CLOUD_SHADOW_STEPS);
    var front = span.y;
    var back = span.y;
    var tau = 0.0;
    if dt > 0.0 {
        // From the sun down.
        for (var i = 0u; i < CLOUD_SHADOW_STEPS; i++) {
            let t = span.y - (f32(i) + 0.5) * dt;
            let c = engine_clouds.origin.xyz + (o + shadow.sun.xyz * t) * engine_clouds.density.w;
            let sigma = engine_cloud_extinction(c, shadow_height(o, t));
            if sigma > 0.0 {
                if tau <= 0.0 {
                    front = t + 0.5 * dt;
                }
                back = t - 0.5 * dt;
                tau += sigma * dt;
            }
        }
    }
    let unit = shadow.up.w;
    let mean = tau * unit / max(front - back, 0.001);
    textureStore(shadow_out, vec2<i32>(id.xy), vec4<f32>(
        clamp(front / unit, -SHADOW_MAX, SHADOW_MAX),
        min(mean, SHADOW_MAX),
        min(tau, SHADOW_MAX),
        0.0,
    ));
}
