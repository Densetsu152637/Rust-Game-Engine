// First pass of engine.atmosphere.lighting: an octahedral map of the sky and the
// planet around the camera, without the sun disks (surfaces get the suns from
// the light list). Composed after atmosphere_march.wgsl.
#import engine::lighting

@group(1) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;
@group(1) @binding(3) var multi_scattering_lut: texture_2d<f32>;
@group(1) @binding(4) var radiance_out: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= vec2<u32>(u32(ENGINE_SKY_MAP_EDGE))) {
        return;
    }
    let dir = engine_sky_direction(vec2<f32>(id.xy) / (ENGINE_SKY_MAP_EDGE - 1.0));
    let range = atm_interval(atmosphere.geometry.z, dir.y);
    var radiance = vec3<f32>(0.0);
    if range.y > range.x {
        let hit = range.z >= 0.0;
        let stop = select(range.y, min(range.y, range.z), hit);
        for (var i = 0u; i < atm_sun_count(); i++) {
            let sun = atm_sun(i);
            let ds = dot(dir, sun.direction);
            let s = atm_march(dir.y, sun.direction.y, ds, range.x, stop, SKY_STEPS);
            var light = atm_inscatter(s, ds);
            if hit {
                light += s.transmittance * atm_ground(sun.direction.y, ds, range.z);
            }
            radiance += light * sun.irradiance;
        }
    }
    radiance = clamp(radiance, vec3<f32>(0.0), vec3<f32>(ATM_MAX_RADIANCE));
    textureStore(radiance_out, vec2<i32>(id.xy), vec4<f32>(radiance, 1.0));
}
