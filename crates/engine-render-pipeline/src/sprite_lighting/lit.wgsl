// Native reference SpriteLit material; existing mesh LIT/legacy Sprite are unchanged.
#import engine::material
struct Output {
    @builtin(position) position: vec4<f32>, @location(0) world: vec3<f32>,
    @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>,
    @location(3) normal: vec3<f32>, @location(6) uv_extent: f32,
}
@vertex fn vs_main(vertex: EngineVertex, @builtin(instance_index) instance: u32) -> Output {
    var out: Output;
    let world = engine_world_from_local(instance)*vec4<f32>(vertex.position,1);
    out.position = engine_clip_from_world()*world;
    out.world = world.xyz; out.uv = vertex.uv; out.color = vertex.color;
    out.normal = vertex.normal;
    out.uv_extent = max(abs(vertex.uv.x),abs(vertex.uv.y));
    return out;
}
@fragment fn fs_main(input: Output, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let color = textureSample(image,image_sampler,input.uv)*input.color*material.tint;
    let v = engine_sprite_view_direction();
    let dx = dpdx(input.world); let dy = dpdy(input.world);
    let geometric = cross(dx,dy);
    var n = geometric/max(length(geometric),1e-18);
    n = select(-n,n,dot(n,v)>=0.0);
    if length(input.normal)>0.000001 { n=normalize(input.normal)*select(-1.0,1.0,front); }
    // Scale-free tangent frame and rounding floor, as in the mesh lit.wgsl.
    let uv_dx = dpdx(input.uv); let uv_dy = dpdy(input.uv);
    let uv_scale = max(max(max(abs(uv_dx.x),abs(uv_dx.y)),max(abs(uv_dy.x),abs(uv_dy.y))),1e-37);
    let tx = uv_dx/uv_scale; let ty = uv_dy/uv_scale;
    let determinant = tx.x*ty.y-tx.y*ty.x;
    // Data slot 1/3 is LINEAR; no sRGB decoding. +G follows increasing v.
    let sampled = textureSample(normal_map,image_sampler,input.uv).xyz*2.0-vec3<f32>(1);
    let uv_noise = 4.8e-7*max(input.uv_extent/uv_scale,1024.0);
    if maps.x>0.5 && abs(determinant)>0.0001*length(tx)*length(ty)+uv_noise {
        let handedness=select(-1.0,1.0,determinant>0.0);
        let tangent=(dx*ty.y-dy*tx.y)*handedness;
        let bitangent=(dy*tx.x-dx*ty.x)*handedness;
        let projected=tangent-n*dot(n,tangent);
        if length(projected)>0.000001*length(tangent) {
            let t=normalize(projected);
            let b=cross(n,t)*select(-1.0,1.0,dot(cross(n,t),bitangent)>=0.0);
            let mapped=mat3x3<f32>(t,b,n)*vec3<f32>(sampled.xy*maps.y,sampled.z);
            if length(mapped)>0.000001 { n=normalize(mapped); }
        }
    }
    let mr=textureSample(metallic_roughness_map,image_sampler,input.uv);
    var surface: EngineSurface;
    surface.albedo=color.rgb;
    surface.metallic=material.options.y*select(1.0,mr.b,maps.z>0.5);
    surface.roughness=material.options.z*select(1.0,mr.g,maps.z>0.5);
    surface.normal=n;
    let lit=engine_direct_lighting(surface,input.world,v,input.position.xy,false)
        +engine_material_indirect_lighting(surface,v,input.position.xy);
    return vec4<f32>(select(lit,color.rgb,material.options.x>0.5),color.a);
}