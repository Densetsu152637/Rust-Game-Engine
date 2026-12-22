// engine.atmosphere.aerial.volume: aerial perspective for surfaces that are not
// in the depth buffer (blended meshes), read by engine_aerial_perspective in
// lighting.wgsl. One invocation marches one column of the sky volume from the
// camera outward and stores, at the end of every slice, the light scattered so
// far and the transmittance. Composed after atmosphere_march.wgsl.
//
// Columns are not cut at the planet: interpolating between a cut and an uncut
// column would darken the horizon. The reader cuts its distance there instead.
#import engine::lighting

@group(1) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;
@group(1) @binding(3) var multi_scattering_lut: texture_2d<f32>;
@group(1) @binding(4) var sky_out: texture_storage_3d<rgba16float, write>;

// Integration steps inside one slice.
const ATM_VOLUME_STEPS: u32 = 2u;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2<u32>(u32(ENGINE_SKY_EDGE))) {
        return;
    }
    // The outer columns lie on the edges of the screen (engine_sky_uv).
    let frag = vec2<f32>(id.xy) / (ENGINE_SKY_EDGE - 1.0) * engine_view.render_size.xy;
    let dir = atm_view_direction(frag);
    let range = atm_interval(atmosphere.geometry.z, dir.y);
    let slices = u32(ENGINE_SKY_AERIAL_SLICES);
    var light = vec3<f32>(0.0);
    var clear = vec3<f32>(1.0);
    var start = range.x;
    for (var k = 0u; k < slices; k++) {
        let share = f32(k + 1u) / f32(slices);
        let end = min(atmosphere.ozone.w * share * share, range.y);
        if end > start {
            var added = vec3<f32>(0.0);
            // The same for every sun.
            var segment = vec3<f32>(1.0);
            for (var i = 0u; i < atm_sun_count(); i++) {
                let sun = atm_sun(i);
                let ds = dot(dir, sun.direction);
                let s = atm_march(dir.y, sun.direction.y, ds, start, end, ATM_VOLUME_STEPS);
                added += atm_inscatter(s, ds) * sun.irradiance;
                segment = s.transmittance;
            }
            light = min(light + clear * added, vec3<f32>(ATM_MAX_RADIANCE));
            clear *= segment;
            start = end;
        }
        textureStore(sky_out, vec3<i32>(vec3<u32>(id.xy, k)), vec4<f32>(light, 1.0));
        textureStore(sky_out, vec3<i32>(vec3<u32>(id.xy, slices + k)), vec4<f32>(clear, 1.0));
    }
}
