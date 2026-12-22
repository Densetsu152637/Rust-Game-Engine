// engine::light_contribution - the one definition of engine_light_contribution.
// Every composed shader that includes it must define engine_light_contribution_screen
// (in the importing module or one that imports that module).

// Outgoing radiance from one light (BRDF x irradiance x shadow).
fn engine_light_contribution(light: EngineLight, surface: EngineSurface, world: vec3<f32>, v: vec3<f32>, receive_shadows: bool) -> vec3<f32> {
    return engine_light_contribution_screen(light, surface, world, v, receive_shadows, vec2<f32>(1.0, 0.0));
}
