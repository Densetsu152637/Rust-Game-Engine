// engine::material for 2D sprites with a material: the same functions and
// material bindings as the 3D module, implemented with the sprite path's
// per-draw uniform. Sprites are unlit: no lights, no shadows, identity model.
#import engine::brdf
#import engine::sprite_common

@group(0) @binding(0) var<uniform> engine_sprite_clip_from_world: mat4x4<f32>;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var image_sampler: sampler;
@group(1) @binding(2) var metallic_roughness_map: texture_2d<f32>;
@group(1) @binding(3) var normal_map: texture_2d<f32>;
@group(2) @binding(0) var<uniform> material: EngineMaterial;
@group(2) @binding(2) var<uniform> maps: vec4<f32>;

fn engine_world_from_local(instance: u32) -> mat4x4<f32> {
    return mat4x4<f32>(vec4<f32>(1.0, 0.0, 0.0, 0.0), vec4<f32>(0.0, 1.0, 0.0, 0.0), vec4<f32>(0.0, 0.0, 1.0, 0.0), vec4<f32>(0.0, 0.0, 0.0, 1.0));
}

fn engine_normal_from_local(instance: u32) -> mat4x4<f32> {
    return engine_world_from_local(instance);
}

fn engine_camera_position() -> vec3<f32> {
    return vec3<f32>(0.0, 0.0, 1.0);
}

fn engine_ambient() -> vec3<f32> {
    return vec3<f32>(0.0);
}

fn engine_light_count() -> u32 {
    return 0u;
}

fn engine_light(index: u32) -> EngineLight {
    return EngineLight(vec3<f32>(0.0), 0.0, vec3<f32>(0.0), 0.0, vec3<f32>(0.0, 0.0, 1.0), ENGINE_LIGHT_DIRECTIONAL, vec3<f32>(1.0, 0.0, 0.0), -1, vec4<f32>(0.0));
}

fn engine_light_incident(light: EngineLight, world: vec3<f32>, n: vec3<f32>, v: vec3<f32>) -> EngineIncident {
    return EngineIncident(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0));
}

fn engine_direct_lighting(surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, frag: vec2<f32>, receive_shadows: bool) -> vec3<f32> {
    return vec3<f32>(0.0);
}

fn engine_light_contribution_screen(light: EngineLight, surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, receive_shadows: bool, screen: vec2<f32>) -> vec3<f32> {
    return vec3<f32>(0.0);
}
