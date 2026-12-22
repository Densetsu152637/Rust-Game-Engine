// engine.particles scene-depth collisions: after integrate has moved the live
// particles, push those that entered a visible surface back out of it. The surface
// is the tangent plane of the depth texel a particle projects to
// (docs/rendering-particles.md).

struct Collider {
    // The jittered view-projection the depth was rendered with, and its inverse, for
    // positions relative to the current local origin.
    clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    // x contact radius, y bounce, z friction, w assumed surface thickness.
    response: vec4<f32>,
    // x seconds simulated by the tick, yzw unused.
    tick: vec4<f32>,
}

// A slot is alive exactly when lifetime > 0.
struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
}

// `known` is false where there is no surface: sky, or outside the texture.
struct SurfacePoint {
    position: vec3<f32>,
    known: bool,
}

@group(0) @binding(0) var<uniform> collider: Collider;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(2) var scene_depth: texture_depth_2d;

fn unproject(ndc: vec3<f32>) -> SurfacePoint {
    let world = collider.world_from_clip * vec4<f32>(ndc, 1.0);
    if abs(world.w) < 1e-20 {
        return SurfacePoint(vec3<f32>(0.0), false);
    }
    return SurfacePoint(world.xyz / world.w, true);
}

fn surface_at(texel: vec2<i32>, size: vec2<i32>) -> SurfacePoint {
    if any(texel < vec2<i32>(0)) || any(texel >= size) {
        return SurfacePoint(vec3<f32>(0.0), false);
    }
    let depth = textureLoad(scene_depth, texel, 0);
    if depth >= 1.0 {
        return SurfacePoint(vec3<f32>(0.0), false);
    }
    let uv = (vec2<f32>(texel) + vec2<f32>(0.5)) / vec2<f32>(size);
    return unproject(vec3<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth));
}

// Unit direction across the surface along `offset`, from the nearer of the two
// neighbours so that it does not span a depth edge; zero without a neighbour.
fn surface_tangent(center: vec3<f32>, texel: vec2<i32>, offset: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    let next = surface_at(texel + offset, size);
    let previous = surface_at(texel - offset, size);
    let forward = next.position - center;
    let backward = center - previous.position;
    var tangent = vec3<f32>(0.0);
    if next.known && (!previous.known || dot(forward, forward) <= dot(backward, backward)) {
        tangent = forward;
    } else if previous.known {
        tangent = backward;
    }
    return tangent / max(length(tangent), 1e-12);
}

// Unit surface normal facing the camera; `toward` (unit, to the camera) where the
// neighbours do not span a plane.
fn surface_normal(center: vec3<f32>, texel: vec2<i32>, size: vec2<i32>, toward: vec3<f32>) -> vec3<f32> {
    let normal = cross(
        surface_tangent(center, texel, vec2<i32>(1, 0), size),
        surface_tangent(center, texel, vec2<i32>(0, 1), size),
    );
    let span = length(normal);
    if span < 1e-4 {
        return toward;
    }
    return normal * (select(1.0, -1.0, dot(normal, toward) < 0.0) / span);
}

@compute @workgroup_size(64)
fn collide(@builtin(global_invocation_id) id: vec3<u32>) {
    let slot = id.x;
    if slot >= arrayLength(&particles) {
        return;
    }
    var p = particles[slot];
    if p.lifetime <= 0.0 {
        return;
    }
    let clip = collider.clip_from_world * vec4<f32>(p.position, 1.0);
    if clip.w < 1e-6 {
        return;
    }
    let ndc = clip.xyz / clip.w;
    if any(abs(ndc.xy) >= vec2<f32>(1.0)) || ndc.z < 0.0 || ndc.z > 1.0 {
        return;
    }
    let size = vec2<i32>(textureDimensions(scene_depth));
    let pixel = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * vec2<f32>(size);
    let texel = clamp(vec2<i32>(pixel), vec2<i32>(0), size - vec2<i32>(1));
    let surface = surface_at(texel, size);
    let camera = unproject(vec3<f32>(ndc.xy, 0.0));
    if !surface.known || !camera.known {
        return;
    }
    let to_camera = camera.position - surface.position;
    let distance = length(to_camera);
    if distance < 1e-6 {
        return;
    }
    let normal = surface_normal(surface.position, texel, size, to_camera / distance);
    // Signed distance of the particle centre in front of the surface, and its speed
    // into it. A particle deeper than the thickness plus this tick's travel is taken
    // to be behind the object, not inside it.
    let height = dot(p.position - surface.position, normal);
    let approach = -dot(p.velocity, normal);
    let radius = collider.response.x;
    let reach = collider.response.w + approach * collider.tick.x;
    if approach <= 0.0 || height >= radius || height < -reach {
        return;
    }
    let sliding = p.velocity + normal * approach;
    p.velocity = sliding * (1.0 - collider.response.z) + normal * (approach * collider.response.y);
    p.position = p.position + normal * (radius - height);
    particles[slot] = p;
}
