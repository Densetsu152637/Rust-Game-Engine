// Second pass of engine.atmosphere.lighting: filters the map of
// atmosphere_environment.wgsl into the octahedral slices of the sky volume,
// radiance for GGX lobes of growing roughness (view = normal = direction) and,
// last, the cosine-weighted mean. See engine_sky_reflection and
// engine_sky_irradiance in lighting.wgsl.
#import engine::lighting

@group(1) @binding(0) var radiance: texture_2d<f32>;
@group(1) @binding(1) var radiance_sampler: sampler;
@group(1) @binding(2) var sky_out: texture_storage_3d<rgba16float, write>;

const PREFILTER_SAMPLES: u32 = 64u;

fn prefilter_radiance(dir: vec3<f32>) -> vec3<f32> {
    let uv = engine_sky_uv(engine_sky_octahedral(dir));
    return textureSampleLevel(radiance, radiance_sampler, uv, 0.0).rgb;
}

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let mean = u32(ENGINE_SKY_ROUGHNESS_SLICES);
    if any(id.xy >= vec2<u32>(u32(ENGINE_SKY_EDGE))) || id.z > mean {
        return;
    }
    let n = engine_sky_direction(vec2<f32>(id.xy) / (ENGINE_SKY_EDGE - 1.0));
    let side = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.y) < 0.9);
    let t = normalize(cross(side, n));
    let b = cross(n, t);
    let roughness = f32(id.z) / (ENGINE_SKY_ROUGHNESS_SLICES - 1.0);
    let alpha = roughness * roughness;
    var sum = vec3<f32>(0.0);
    var weights = 0.0;
    for (var i = 0u; i < PREFILTER_SAMPLES; i++) {
        let xi = (f32(i) + 0.5) / f32(PREFILTER_SAMPLES);
        // Golden-angle spiral: even over the disk for any sample count.
        let phi = f32(i) * 2.39996323;
        let ggx = (1.0 - xi) / (1.0 + (alpha * alpha - 1.0) * xi);
        let square = select(ggx, 1.0 - xi, id.z == mean);
        let sine = sqrt(max(1.0 - square, 0.0));
        let h = (t * cos(phi) + b * sin(phi)) * sine + n * sqrt(square);
        if id.z == mean {
            sum += prefilter_radiance(h);
            weights += 1.0;
        } else {
            let l = 2.0 * dot(n, h) * h - n;
            let weight = max(dot(n, l), 0.0);
            sum += prefilter_radiance(l) * weight;
            weights += weight;
        }
    }
    let slice = 2u * u32(ENGINE_SKY_AERIAL_SLICES) + id.z;
    textureStore(sky_out, vec3<i32>(vec3<u32>(id.xy, slice)), vec4<f32>(sum / max(weights, 0.0001), 1.0));
}
