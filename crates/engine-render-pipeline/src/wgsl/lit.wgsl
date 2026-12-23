// The built-in metallic-roughness material (engine material contract).
#import engine::material

struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    // Magnitude of the vertex UVs. Locations 4 and 5 belong to the lightmapped variant.
    @location(6) uv_extent: f32,
    @location(3) normal: vec3<f32>,
}

@vertex fn vs_main(vertex: EngineVertex, @builtin(instance_index) instance: u32) -> Output {
    var out: Output;
    let world = engine_world_from_local(instance) * vec4<f32>(vertex.position, 1.0);
    out.position = engine_clip_from_world() * world;
    out.world = world.xyz;
    out.uv = vertex.uv;
    out.uv_extent = max(abs(vertex.uv.x), abs(vertex.uv.y));
    out.color = vertex.color;
    out.normal = (engine_normal_from_local(instance) * vec4<f32>(vertex.normal, 0.0)).xyz;
    return out;
}

@fragment fn fs_main(input: Output, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let color = textureSample(image, image_sampler, input.uv) * input.color * material.tint;
    let derivative_normal = cross(dpdx(input.world), dpdy(input.world));
    var n = derivative_normal / max(length(derivative_normal), 1e-18);
    let v = normalize(engine_camera_position() - input.world);
    // Derivative normals face the viewed side; authored normals follow triangle winding.
    n = select(-n, n, dot(n, v) >= 0.0);
    if length(input.normal) > 0.000001 { n = normalize(input.normal) * select(-1.0, 1.0, front); }
    let dx = dpdx(input.world);
    let dy = dpdy(input.world);
    engine_set_receiver(n, dx, dy); // The surface itself, before its normal map.
    // Only the directions of the UV derivatives matter. Dividing both by their largest component
    // keeps the products in range and the test below independent of magnification and UV scale.
    let uv_dx = dpdx(input.uv);
    let uv_dy = dpdy(input.uv);
    let uv_scale = max(max(max(abs(uv_dx.x), abs(uv_dx.y)), max(abs(uv_dy.x), abs(uv_dy.y))), 1e-37);
    let tx = uv_dx / uv_scale;
    let ty = uv_dy / uv_scale;
    let determinant = tx.x * ty.y - tx.y * ty.x;
    let sampled_normal = textureSample(normal_map, image_sampler, input.uv).xyz * 2.0 - vec3<f32>(1.0);
    // Interpolated UVs carry a few f32 rounding steps of error, which the division by uv_scale
    // magnifies close up. The error follows the vertex UVs, not the UV of the pixel, which can be
    // zero in the middle of a large triangle. The minimum covers the error of the interpolation
    // weights where the vertex UVs are small too.
    let uv_noise = 4.8e-7 * max(input.uv_extent / uv_scale, 1024.0);
    // The determinant over the lengths is the sine of the angle between the derivatives: zero, up
    // to that error, where the UVs collapse to a line or point.
    if maps.x > 0.5 && abs(determinant) > 0.0001 * length(tx) * length(ty) + uv_noise {
        let handedness = select(-1.0, 1.0, determinant > 0.0);
        let tangent = (dx * ty.y - dy * tx.y) * handedness;
        let bitangent = (dy * tx.x - dx * ty.x) * handedness;
        let projected = tangent - n * dot(n, tangent);
        if length(projected) > 0.000001 * length(tangent) {
            let t = normalize(projected);
            let b = cross(n, t) * select(-1.0, 1.0, dot(cross(n, t), bitangent) >= 0.0);
            let mapped = mat3x3<f32>(t, b, n) * vec3<f32>(sampled_normal.xy * maps.y, sampled_normal.z);
            if length(mapped) > 0.000001 { n = normalize(mapped); }
        }
    }
    let mr = textureSample(metallic_roughness_map, image_sampler, input.uv);
    var surface: EngineSurface;
    surface.albedo = color.rgb;
    surface.metallic = material.options.y * select(1.0, mr.b, maps.z > 0.5);
    surface.roughness = material.options.z * select(1.0, mr.g, maps.z > 0.5);
    surface.normal = n;
    // Decals describe the opaque surface of the pixel, not a blended one before it.
    if maps.w <= 0.5 { surface = engine_decal_surface(surface, input.position.xy); }
    let direct = engine_direct_lighting(surface, input.world, v, input.position.xy, material.options.w > 0.5);
    let ambient = engine_material_indirect_lighting(surface, v, input.position.xy);
    let shaded = direct + ambient;
    var result = select(shaded, color.rgb, material.options.x > 0.5);
    // Blended meshes are drawn after the full-screen aerial perspective and fog.
    if maps.w > 0.5 {
        result = engine_aerial_perspective(result, input.world, input.position.xy);
        result = engine_surface_fog(result, input.world, input.position.xy);
    }
    return vec4<f32>(result, color.a);
}
