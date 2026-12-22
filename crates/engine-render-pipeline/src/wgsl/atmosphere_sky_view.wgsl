// Sky-view table of one camera and sun: scattering and transmittance over direction,
// rendered each frame and read by atmosphere_sky.wgsl. Columns are the azimuth
// from the sun (0..pi, the sky is symmetric), the first half of the rows the
// directions above the horizon and the second half those below it, both dense
// near the horizon. Composed after atmosphere_march.wgsl.
@group(1) @binding(0) var<uniform> atmosphere: Atmosphere;
@group(1) @binding(1) var transmittance_lut: texture_2d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;
@group(1) @binding(3) var multi_scattering_lut: texture_2d<f32>;

struct SkyView {
    @location(0) diffuse: vec4<f32>,
    @location(1) mie: vec4<f32>,
    @location(2) transmittance: vec4<f32>,
}

@vertex fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs_main(@builtin(position) frag: vec4<f32>) -> SkyView {
    var s = atm_no_scatter();
    let index = u32(atmosphere.geometry.w);
    if index < atm_sun_count() {
        let sun = atm_sun(index).direction;
        let texel = floor(frag.xy);
        let rows = 0.5 * ATM_SKY_VIEW_SIZE.y;
        let below = texel.y >= rows;
        let y = (texel.y - select(0.0, rows, below)) / (rows - 1.0);
        let horizon = atm_horizon_angle();
        let zenith = select(horizon * (1.0 - y * y), horizon + (ATM_PI - horizon) * y * y, below);
        let azimuth = ATM_PI * texel.x / (ATM_SKY_VIEW_SIZE.x - 1.0);
        let mu = cos(zenith);
        let ds = mu * sun.y
            + sin(zenith) * sqrt(max(1.0 - sun.y * sun.y, 0.0)) * cos(azimuth);
        let altitude = atmosphere.geometry.z;
        let p = (atmosphere.geometry.x + altitude) * mu;
        let tangent = atm_horizon_distance(altitude);
        let ground = max(-p - sqrt(max(p * p - tangent * tangent, 0.0)), 0.0);
        let stop = select(atm_exit_distance(altitude, p), ground, below);
        s = atm_march(mu, sun.y, clamp(ds, -1.0, 1.0), 0.0, stop, SKY_STEPS);
    }
    var out: SkyView;
    out.diffuse = vec4<f32>(s.diffuse, 1.0);
    out.mie = vec4<f32>(s.mie, 1.0);
    out.transmittance = vec4<f32>(s.transmittance, 1.0);
    return out;
}
