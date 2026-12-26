// engine.particles billboards: one camera-facing quad per draw list entry, read
// from the simulation buffer. Dead entries collapse outside the clip volume.
// `vs` / `fs` draw plain discs; `vs_shaded` / `fs_shaded` add the soft fade, the
// texture and the lighting of group 2.
#import engine::view
#import engine::lighting

struct Emitter {
    origin: vec4<f32>,
    axis: vec4<f32>,
    tangent: vec4<f32>,
    bitangent: vec4<f32>,
    gravity: vec4<f32>,
    life_dt: vec4<f32>,
    counts: vec4<u32>,
    base: vec4<u32>,
    start_color: vec4<f32>,
    end_color: vec4<f32>,
    // x start size (half width in world units), y end size.
    size: vec4<f32>,
}

struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
}

struct Shading {
    // x soft fade distance in world units (0 = hard edges), y 1 = textured,
    // z 1 = lit, w unused.
    params: vec4<f32>,
}

@group(1) @binding(0) var<uniform> emitter: Emitter;
@group(1) @binding(1) var<storage, read> particles: array<Particle>;
// x sort key, y pool slot, in draw order (particles_order.wgsl).
@group(1) @binding(2) var<storage, read> entries: array<vec2<u32>>;
@group(2) @binding(0) var<uniform> shading: Shading;
@group(2) @binding(1) var sprite: texture_2d<f32>;
@group(2) @binding(2) var sprite_sampler: sampler;
// The scene depth when the fade distance is above zero, else a placeholder that is
// never read.
@group(2) @binding(3) var scene_depth: texture_depth_2d;

// The particle of draw list entry `instance`; one without a slot is dead.
fn listed_particle(instance: u32) -> Particle {
    let slot = entries[instance].y;
    if slot >= arrayLength(&particles) {
        return Particle(vec3<f32>(0.0), 0.0, vec3<f32>(0.0), 0.0);
    }
    return particles[slot];
}

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) corner: vec2<f32>,
    @location(1) color: vec4<f32>,
}

struct ShadedOut {
    @builtin(position) position: vec4<f32>,
    @location(0) corner: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
}

// Vertex `index` of the quad of draw list entry `instance`.
fn billboard(index: u32, instance: u32) -> ShadedOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    var out: ShadedOut;
    let p = listed_particle(instance);
    if p.lifetime <= 0.0 {
        out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        out.corner = vec2<f32>(0.0);
        out.color = vec4<f32>(0.0);
        out.world = vec3<f32>(0.0);
        return out;
    }
    let t = clamp(p.age / p.lifetime, 0.0, 1.0);
    let size = mix(emitter.size.x, emitter.size.y, t);
    let corner = corners[index];
    let right = engine_view.world_from_view[0].xyz;
    let up = engine_view.world_from_view[1].xyz;
    let world = p.position + (right * corner.x + up * corner.y) * size;
    out.position = engine_clip_from_world() * vec4<f32>(world, 1.0);
    out.corner = corner;
    out.color = mix(emitter.start_color, emitter.end_color, t);
    out.world = world;
    return out;
}

@vertex
fn vs(@builtin(vertex_index) index: u32, @builtin(instance_index) instance: u32) -> Out {
    let vertex = billboard(index, instance);
    var out: Out;
    out.position = vertex.position;
    out.corner = vertex.corner;
    out.color = vertex.color;
    return out;
}

@vertex
fn vs_shaded(@builtin(vertex_index) index: u32, @builtin(instance_index) instance: u32) -> ShadedOut {
    return billboard(index, instance);
}

// Premultiplied output: the alpha pipeline blends One / OneMinusSrcAlpha, the
// additive pipeline One / One on colour.
@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    if dot(in.corner, in.corner) > 1.0 {
        discard;
    }
    return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
}

// 0 where the scene surface behind the fragment touches the billboard, 1 from the
// fade distance on and in front of the sky.
fn soft_fade(frag: vec2<f32>, world: vec3<f32>) -> f32 {
    let depth = textureLoad(scene_depth, engine_screen_texel(frag, textureDimensions(scene_depth)), 0);
    if depth >= 1.0 {
        return 1.0;
    }
    let uv = frag * engine_view.render_size.zw;
    let scene = engine_view.view_from_clip * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    if abs(scene.w) < 1e-20 {
        return 1.0;
    }
    let gap = -scene.z / scene.w - engine_view_depth(world);
    return clamp(gap / max(shading.params.x, 1e-6), 0.0, 1.0);
}

// `albedo` lit as a matte sphere filling the billboard: direct lights with their
// shadows, plus the constant ambient.
fn sphere_lighting(in: ShadedOut, albedo: vec3<f32>) -> vec3<f32> {
    let bulge = sqrt(max(1.0 - dot(in.corner, in.corner), 0.0));
    let axes = engine_view.world_from_view;
    var surface: EngineSurface;
    surface.albedo = albedo;
    surface.metallic = 0.0;
    surface.roughness = 1.0;
    surface.normal = normalize(axes[0].xyz * in.corner.x + axes[1].xyz * in.corner.y + axes[2].xyz * bulge);
    let to_camera = engine_camera_position() - in.world;
    let v = to_camera / max(length(to_camera), 1e-6);
    return engine_direct_lighting(surface, in.world, v, in.position.xy, true)
        + engine_indirect_lighting(surface, v, in.position.xy);
}

// `fs` with the group 2 settings; the same premultiplied output.
fn shade_billboard(in: ShadedOut) -> vec4<f32> {
    let texel = textureSample(sprite, sprite_sampler, in.corner * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5));
    var color = in.color;
    if shading.params.y > 0.5 {
        // The texture's alpha shapes the whole quad.
        color *= texel;
    } else if dot(in.corner, in.corner) > 1.0 {
        discard;
    }
    if shading.params.x > 0.0 {
        color.a *= soft_fade(in.position.xy, in.world);
    }
    // Adds nothing under either blend; skip the lighting.
    if color.a <= 0.0 {
        discard;
    }
    if shading.params.z > 0.5 {
        color = vec4<f32>(sphere_lighting(in, color.rgb), color.a);
    }
    return vec4<f32>(color.rgb * color.a, color.a);
}

@fragment
fn fs_shaded(in: ShadedOut) -> @location(0) vec4<f32> {
    return shade_billboard(in);
}

// No depth attachment at half resolution. Match the full-resolution LessEqual
// test against the same representative texel used by the composite.
@fragment
fn fs_half(in: ShadedOut) -> @location(0) vec4<f32> {
    var full = in;
    full.position.x = in.position.x * 2.0 + 0.5;
    full.position.y = in.position.y * 2.0 + 0.5;
    let color = shade_billboard(full);
    if in.position.z > textureLoad(scene_depth, vec2<i32>(full.position.xy), 0) {
        discard;
    }
    return color;
}
