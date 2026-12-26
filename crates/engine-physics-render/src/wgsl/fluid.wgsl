// physics.fluid: sphere impostors. Each particle is a camera-facing quad; the fragment shader
// reconstructs the sphere (normal and depth) so spheres intersect scene geometry and each
// other correctly, and shades it with the view's light list.
#import engine::view
#import engine::lighting

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) corner: vec2<f32>,
    @location(1) center: vec4<f32>,
    @location(2) color: vec4<f32>,
}

struct FragmentOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@vertex fn vs(
    @builtin(vertex_index) index: u32,
    @location(0) center: vec4<f32>,
    @location(1) color: vec4<f32>,
) -> Out {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0),
    );
    let corner = corners[index];
    let right = engine_view.world_from_view[0].xyz;
    let up = engine_view.world_from_view[1].xyz;
    let world = center.xyz + (right * corner.x + up * corner.y) * center.w;
    var out: Out;
    out.position = engine_clip_from_world() * vec4<f32>(world, 1.0);
    out.corner = corner;
    out.center = center;
    out.color = color;
    return out;
}

struct SurfaceOut {
    @location(0) color: vec4<f32>,
    @location(1) front: f32,
    @location(2) thickness: f32,
    @location(3) normal: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

fn shade(in: Out) -> SurfaceOut {
    let r2 = dot(in.corner, in.corner);
    if r2 > 1.0 {
        discard;
    }
    let right = engine_view.world_from_view[0].xyz;
    let up = engine_view.world_from_view[1].xyz;
    let toward_camera = normalize(engine_camera_position() - in.center.xyz);
    let n = normalize(right * in.corner.x + up * in.corner.y + toward_camera * sqrt(1.0 - r2));
    let world = in.center.xyz + n * in.center.w;
    let clip = engine_clip_from_world() * vec4<f32>(world, 1.0);
    // A sphere can cross the eye even when the billboard itself is in front.
    if !(clip.w > 0.0 && clip.w <= 3.4028234e38 && abs(clip.z) <= 3.4028234e38) {
        discard;
    }
    let v = normalize(engine_camera_position() - world);
    var surface: EngineSurface;
    surface.albedo = in.color.rgb;
    surface.metallic = 0.0;
    surface.roughness = 0.35;
    surface.normal = n;
    let direct = engine_direct_lighting(surface, world, v, in.position.xy, true);
    let ambient = engine_indirect_lighting(surface, v, in.position.xy);
    var out: SurfaceOut;
    out.front = clamp(clip.z, 0.0, clip.w) / clip.w;
    out.thickness = 2.0 * in.center.w * sqrt(1.0 - r2);
    out.normal = vec4<f32>(0.5 * n + vec3<f32>(0.5), 1.0);
    out.color = vec4<f32>(direct + ambient, in.color.a);
    out.depth = out.front;
    return out;
}

@fragment fn fs(in: Out) -> FragmentOut {
    let hit = shade(in);
    return FragmentOut(hit.color, hit.depth);
}

@fragment fn fs_surface(in: Out) -> SurfaceOut {
    return shade(in);
}
