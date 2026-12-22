// Bakes the two tables that depend only on the medium: transmittance to space
// and isotropic multiple scattering (Hillaire 2020). Composed after
// atmosphere.wgsl; needs no view. The transmittance pass binds only the
// uniform, the multiple-scattering pass also the finished transmittance.
@group(0) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(0) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(0) @binding(2) var lut_sampler: sampler;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs_transmittance(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let x = (frag.xy - vec2<f32>(0.5)) / (ATM_TRANSMITTANCE_SIZE - vec2<f32>(1.0));
    let planet = atmosphere.geometry.x;
    let thick = atmosphere.geometry.y;
    let horizon = x.y * atm_shell_distance();
    let h = min(atm_height(horizon * horizon), thick);
    let range = atm_exit_range(h, horizon);
    let exit = range.x + x.x * range.y;
    // The ray leaving after `exit` metres; straight up at the very top.
    var p = planet + h;
    if exit > 1.0e-3 {
        let c = max((thick - h) * (2.0 * planet + thick + h), 0.0);
        p = clamp((c - exit * exit) / (2.0 * exit), -horizon, planet + h);
    }
    return vec4<f32>(exp(-atm_optical_depth(h, p)), 1.0);
}

// Radiance scattered twice or more per unit sun irradiance and unit scattering
// coefficient, taken as isotropic: the second-order light from
// MULTI_DIRECTIONS^2 directions times the geometric series of the higher ones.
@fragment fn fs_multi_scattering(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let x = (frag.xy - vec2<f32>(0.5)) / (ATM_MULTI_SCATTERING_SIZE - vec2<f32>(1.0));
    let s = x.x * 2.0 - 1.0;
    let sun_mu = sign(s) * s * s;
    let sun_sine = sqrt(max(1.0 - sun_mu * sun_mu, 0.0));
    let planet = atmosphere.geometry.x;
    let horizon = x.y * atm_shell_distance();
    let u0 = horizon * horizon;
    let altitude = min(atm_height(u0), atmosphere.geometry.y);
    let r0 = planet + altitude;
    var second = vec3<f32>(0.0);
    var ratio = vec3<f32>(0.0);
    for (var i = 0u; i < MULTI_DIRECTIONS; i++) {
        let mu = 1.0 - 2.0 * (f32(i) + 0.5) / f32(MULTI_DIRECTIONS);
        let sine = sqrt(max(1.0 - mu * mu, 0.0));
        let range = atm_interval(altitude, mu);
        let hit = range.z >= 0.0;
        let stop = select(range.y, min(range.y, range.z), hit);
        for (var j = 0u; j < MULTI_DIRECTIONS; j++) {
            let phi = 2.0 * ATM_PI * (f32(j) + 0.5) / f32(MULTI_DIRECTIONS);
            let ds = mu * sun_mu + sine * sun_sine * cos(phi);
            var transmittance = vec3<f32>(1.0);
            var previous = 0.0;
            for (var k = 1u; k <= MULTI_STEPS; k++) {
                let f = f32(k) / f32(MULTI_STEPS);
                let edge = stop * f * f;
                let dt = edge - previous;
                let t = previous + 0.5 * dt;
                previous = edge;
                let h = max(atm_height(u0 + 2.0 * r0 * mu * t + t * t), 0.0);
                let scattering = atmosphere.rayleigh.rgb * atm_rayleigh_density(h)
                    + vec3<f32>(atmosphere.mie.x * atm_mie_density(h));
                let extinction = atm_extinction(h);
                let weight = transmittance * scattering * atm_step_integral(extinction, dt);
                ratio += weight;
                second += weight * atm_sun_transmittance(h, r0 * sun_mu + t * ds) / (4.0 * ATM_PI);
                transmittance *= exp(-extinction * dt);
            }
            if hit {
                let ps = r0 * sun_mu + stop * ds;
                second += transmittance * atmosphere.ground.rgb
                    * (max(ps / planet, 0.0) / ATM_PI) * atm_sun_transmittance(0.0, ps);
            }
        }
    }
    let share = 1.0 / f32(MULTI_DIRECTIONS * MULTI_DIRECTIONS);
    let series = vec3<f32>(1.0) - min(ratio * share, vec3<f32>(ATM_MAX_SCATTER_RATIO));
    return vec4<f32>(second * share / series, 1.0);
}
