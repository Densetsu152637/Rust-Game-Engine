// engine::light_contribution - the one definition of engine_light_contribution.
// Every module that imports it defines engine_light_contribution_screen.

// Outgoing radiance from one light (BRDF x irradiance x shadow).
fn engine_light_contribution(light: EngineLight, surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, receive_shadows: bool) -> vec3<f32> {
    return engine_light_contribution_screen(light, surface, world, v, receive_shadows, vec2<f32>(1.0, 0.0));
}
