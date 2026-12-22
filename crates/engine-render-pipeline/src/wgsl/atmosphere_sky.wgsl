// engine.atmosphere: sky, planet and sun disk where scene depth is at the far
// plane, added to the background. Composed after atmosphere_march.wgsl.
@group(1) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;
@group(1) @binding(3) var multi_scattering_lut: texture_2d<f32>;
// The three targets of atmosphere_sky_view.wgsl.
@group(1) @binding(4) var sky_view_diffuse: texture_2d<f32>;
@group(1) @binding(5) var sky_view_mie: texture_2d<f32>;
@group(1) @binding(6) var sky_view_transmittance: texture_2d<f32>;

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    // Depth 1.0: the LessEqual test keeps only pixels still at the far plane.
    return vec4<f32>(uv * 2.0 - 1.0, 1.0, 1.0);
}

// Scattering along dir from the sky-view table; `hit`: the ray meets the planet.
fn atm_sky_view(dir: vec3<f32>, sun: vec3<f32>, hit: bool) -> AtmScatter {
    let view_side = length(dir.xz);
    let sun_side = length(sun.xz);
    var azimuth = 0.0;
    // Without a horizontal part the azimuth does not matter.
    if view_side * sun_side > 1.0e-6 {
        azimuth = acos(clamp(dot(dir.xz, sun.xz) / (view_side * sun_side), -1.0, 1.0));
    }
    let zenith = atan2(view_side, dir.y);
    let horizon = atm_horizon_angle();
    let rows = 0.5 * ATM_SKY_VIEW_SIZE.y;
    // Texel centres of one half only, so filtering never crosses the horizon.
    var row: f32;
    if hit {
        row = rows + sqrt(clamp((zenith - horizon) / (ATM_PI - horizon), 0.0, 1.0)) * (rows - 1.0);
    } else {
        row = sqrt(clamp((horizon - zenith) / horizon, 0.0, 1.0)) * (rows - 1.0);
    }
    let column = clamp(azimuth / ATM_PI, 0.0, 1.0) * (ATM_SKY_VIEW_SIZE.x - 1.0);
    let uv = (vec2<f32>(column, row) + vec2<f32>(0.5)) / ATM_SKY_VIEW_SIZE;
    return AtmScatter(
        textureSampleLevel(sky_view_diffuse, lut_sampler, uv, 0.0).rgb,
        textureSampleLevel(sky_view_mie, lut_sampler, uv, 0.0).rgb,
        textureSampleLevel(sky_view_transmittance, lut_sampler, uv, 0.0).rgb,
    );
}

// Coverage over solid angle of the sun disk at `angle` from its centre.
fn atm_sun_disk(angle: f32) -> f32 {
    let radius = atmosphere.layer.w;
    if radius <= ATM_MIN_SUN_RADIUS {
        return 0.0;
    }
    let coverage = 1.0 - smoothstep(0.8 * radius, radius, angle);
    let half_sine = sin(0.5 * radius);
    return coverage / (4.0 * ATM_PI * half_sine * half_sine * ATM_DISK_NORMALISATION);
}

// Radiance seen along dir where no geometry covers the pixel: scattered
// light, the Lambertian planet below the horizon and the sun disk.
fn atm_sky(dir: vec3<f32>, sun: vec3<f32>, irradiance: vec3<f32>) -> vec3<f32> {
    let planet = atmosphere.geometry.x;
    let altitude = atmosphere.geometry.z;
    let ds = dot(dir, sun);
    let range = atm_interval(altitude, dir.y);
    let hit = range.z >= 0.0;
    var s = atm_no_scatter();
    var radiance = vec3<f32>(0.0);
    if range.y > range.x {
        if altitude <= atmosphere.geometry.y {
            s = atm_sky_view(dir, sun, hit);
        } else {
            // From space the shell covers too few rows of the table.
            let stop = select(range.y, min(range.y, range.z), hit);
            s = atm_march(dir.y, sun.y, ds, range.x, stop, SKY_STEPS);
        }
        radiance = atm_inscatter(s, ds) * irradiance;
        if hit {
            let ps = (planet + altitude) * sun.y + range.z * ds;
            let lit = atm_sun_transmittance(0.0, ps) * max(ps / planet, 0.0);
            radiance += s.transmittance * atmosphere.ground.rgb / ATM_PI * irradiance * lit;
        }
    }
    if !hit {
        let disk = atm_sun_disk(atan2(length(cross(dir, sun)), ds));
        radiance += s.transmittance * irradiance * disk;
    }
    return clamp(radiance, vec3<f32>(0.0), vec3<f32>(ATM_MAX_RADIANCE));
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    var sun = vec3<f32>(0.0, 1.0, 0.0);
    var irradiance = vec3<f32>(0.0);
    if !atm_sun_irradiance(&sun, &irradiance) {
        return vec4<f32>(0.0);
    }
    let radiance = atm_sky(atm_view_direction(frag.xy), sun, irradiance);
    return vec4<f32>(radiance, 0.0);
}
