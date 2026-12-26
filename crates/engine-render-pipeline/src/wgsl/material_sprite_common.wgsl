// engine::sprite_common - declarations shared by both sprite implementations
// of engine::material (lit and unlit). The importing module supplies
// engine_world_from_local, engine_ambient, engine_light_contribution_screen and
// the engine_sprite_clip_from_world binding.
#import engine::brdf
#import engine::light_contribution

struct EngineVertex {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) normal: vec3<f32>,
}

const ENGINE_LIGHT_DIRECTIONAL: u32 = 0u;
const ENGINE_LIGHT_POINT: u32 = 1u;
const ENGINE_LIGHT_SPOT: u32 = 2u;
const ENGINE_LIGHT_AREA: u32 = 3u;

struct EngineLight {
    color: vec3<f32>,
    intensity: f32,
    position: vec3<f32>,
    range: f32,
    direction: vec3<f32>,
    kind: u32,
    tangent: vec3<f32>,
    shadow_index: i32,
    params: vec4<f32>,
}

struct EngineIncident {
    l: vec3<f32>,
    irradiance: vec3<f32>,
}

struct EngineMaterial {
    tint: vec4<f32>,
    options: vec4<f32>,
}

fn engine_previous_world_from_local(instance: u32) -> mat4x4<f32> {
    return engine_world_from_local(instance);
}

fn engine_clip_from_world() -> mat4x4<f32> {
    return engine_sprite_clip_from_world;
}

fn engine_view_depth(world: vec3<f32>) -> f32 {
    return 0.0;
}

fn engine_light_visibility(light: EngineLight, world: vec3<f32>, n: vec3<f32>) -> f32 {
    return 1.0;
}

// Sprites have no shadow maps.
fn engine_sun_contact(world: vec3<f32>, facing: vec3<f32>, v: vec3<f32>) -> f32 {
    return 1.0;
}

fn engine_direct_lighting_with_sun(surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, frag: vec2<f32>, receive_shadows: bool, sun: f32) -> vec3<f32> {
    return engine_direct_lighting(surface, world, v, frag, receive_shadows);
}

fn engine_cascade_index(light: EngineLight, world: vec3<f32>) -> i32 {
    return -1;
}

fn engine_indirect_lighting(surface: EngineSurface, v: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    return surface.albedo * (1.0 - surface.metallic) * engine_ambient();
}

fn engine_material_indirect_lighting(surface: EngineSurface, v: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    return engine_indirect_lighting(surface, v, frag);
}

// Decals do not reach sprites.
fn engine_decal_surface(surface: EngineSurface, frag: vec2<f32>) -> EngineSurface {
    return surface;
}

// Sprites have no air and no fog in front of them.
fn engine_aerial_perspective(color: vec3<f32>, world: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    return color;
}

fn engine_surface_fog(color: vec3<f32>, world: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    return color;
}

// The shared lit source can also target sprites. Their layout has no diffusion profile.
fn engine_lit_direct(surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, frag: vec2<f32>, sun: f32, red: f32) -> vec3<f32> {
    return engine_direct_lighting_with_sun(surface, world, v, frag, material.options.w > 0.5, sun);
}
