// Ray integration over the baked tables, shared by the sky-view, sky, sky
// lighting and aerial-perspective passes. Composed after `#import engine::view`,
// scatter.wgsl and atmosphere.wgsl; the pass also declares
// `multi_scattering_lut`.
const ATM_MAX_RADIANCE: f32 = 60000.0;
// Keeps absurd light values finite; far above anything Rgba16Float shows.
const ATM_MAX_IRRADIANCE: f32 = 1.0e20;

// In-scattered light per unit sun irradiance. The Mie part leaves out its phase
// function, which is too sharp around the sun to interpolate in a table.
struct AtmScatter {
    // Rayleigh (with its phase) plus multiple scattering.
    diffuse: vec3<f32>,
    // Single Mie scattering without the phase function.
    mie: vec3<f32>,
    transmittance: vec3<f32>,
}

fn atm_no_scatter() -> AtmScatter {
    return AtmScatter(vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn atm_rayleigh_phase(mu: f32) -> f32 {
    return 3.0 / (16.0 * ATM_PI) * (1.0 + mu * mu);
}

// Radiance per unit irradiance for scattering cosine ds.
fn atm_inscatter(s: AtmScatter, ds: f32) -> vec3<f32> {
    return s.diffuse + s.mie * scatter_cornette_shanks(ds, atmosphere.mie.w);
}

// Multiply scattered radiance per unit irradiance and scattering coefficient at
// altitude h with vertical sun cosine sun_mu.
fn atm_multi_scattering(h: f32, sun_mu: f32) -> vec3<f32> {
    let mu = clamp(sun_mu, -1.0, 1.0);
    let hc = clamp(h, 0.0, atmosphere.geometry.y);
    let x = vec2<f32>(
        0.5 + 0.5 * sign(mu) * sqrt(abs(mu)),
        atm_horizon_distance(hc) / atm_shell_distance(),
    );
    let uv = atm_table_uv(x, ATM_MULTI_SCATTERING_SIZE);
    return textureSampleLevel(multi_scattering_lut, lut_sampler, uv, 0.0).rgb;
}

// Light scattered toward the camera between t0 and t1 along a ray with
// vertical cosine mu; sun_mu is the sun's vertical cosine, ds the cosine
// between ray and sun.
fn atm_march(mu: f32, sun_mu: f32, ds: f32, t0: f32, t1: f32, steps: u32) -> AtmScatter {
    let planet = atmosphere.geometry.x;
    let altitude = atmosphere.geometry.z;
    let r0 = planet + altitude;
    let u0 = altitude * (2.0 * planet + altitude);
    let phase_r = atm_rayleigh_phase(ds);
    var result = atm_no_scatter();
    var previous = t0;
    for (var i = 1u; i <= steps; i++) {
        let f = f32(i) / f32(steps);
        let edge = t0 + (t1 - t0) * f * f;
        let dt = edge - previous;
        let t = previous + 0.5 * dt;
        previous = edge;
        let h = max(atm_height(u0 + 2.0 * r0 * mu * t + t * t), 0.0);
        let ps = r0 * sun_mu + t * ds;
        let sun = atm_sun_transmittance(h, ps);
        let rayleigh = atmosphere.rayleigh.rgb * atm_rayleigh_density(h);
        let mie = vec3<f32>(atmosphere.mie.x * atm_mie_density(h));
        let extinction = atm_extinction(h);
        // Source constant over the step, exponential extinction inside it.
        let weight = result.transmittance * atm_step_integral(extinction, dt);
        result.diffuse += weight * (rayleigh * phase_r * sun
            + (rayleigh + mie) * atm_multi_scattering(h, ps / (planet + h)));
        result.mie += weight * mie * sun;
        result.transmittance *= exp(-extinction * dt);
    }
    return result;
}

// Zenith angle of the camera's horizon (camera inside the shell).
fn atm_horizon_angle() -> f32 {
    return ATM_PI - atan2(atmosphere.geometry.x, atm_horizon_distance(atmosphere.geometry.z));
}

// World-space direction of the ray through render-target pixel `frag`
// (scatter.wgsl).
fn atm_view_direction(frag: vec2<f32>) -> vec3<f32> {
    return scatter_view_direction(frag);
}

struct AtmSun {
    // Unit vector toward the sun.
    direction: vec3<f32>,
    // Above the atmosphere, times the intensity setting.
    irradiance: vec3<f32>,
}

// The first ATM_MAX_SUNS directional lights are suns.
fn atm_sun_count() -> u32 {
    return min(engine_lights.counts.y, ATM_MAX_SUNS);
}

// Sun `index` (below atm_sun_count). Its irradiance is the uniform's when the
// host set one (the light itself may already be attenuated for surfaces).
fn atm_sun(index: u32) -> AtmSun {
    let light = engine_light(index);
    let authored = atmosphere.suns[index];
    let incoming = select(light.color * light.intensity, authored.rgb, authored.w > 0.5);
    return AtmSun(
        normalize(light.direction),
        min(incoming, vec3<f32>(ATM_MAX_IRRADIANCE)) * atmosphere.ground.w,
    );
}

// Radiance per unit irradiance the Lambertian planet sends back along a ray
// that meets it after `reach` metres; `ds` is the cosine between ray and sun.
fn atm_ground(sun_mu: f32, ds: f32, reach: f32) -> vec3<f32> {
    let planet = atmosphere.geometry.x;
    let ps = (planet + atmosphere.geometry.z) * sun_mu + reach * ds;
    return atmosphere.ground.rgb / ATM_PI * atm_sun_transmittance(0.0, ps) * max(ps / planet, 0.0);
}
