// engine::sun_contact - the sun's shadow where a caster meets the receiver.
// The shadow filter of engine::lighting reads the map over an area of texels, and compares
// closer to the light than the receiver is. Where a surface without thickness stands on
// the receiver, both reach past it, and a lit line follows the seam. This module asks the
// map a different question: does a plane that meets the receiver between this point and
// the sun cover it?
// It is one function without a loop, to be called once per fragment and outside the loops
// over the lights. Two earlier forms in the path of every light hung the device (NVIDIA RTX
// 5080, Vulkan), another such form ran clean. The cause is unknown; this form only stays
// away from what set it off.

// Distance behind the receiver, seen from the sun, at which the map is read. All distances
// here are in shadow texels. The four texels read lie within about 4 of the point, so walls
// farther than that from a corner of a room do not disturb each other.
const ENGINE_CONTACT_DISTANCE: f32 = 2.75;
// Smallest height of the caster above the receiver at the place read, and the largest. A
// standing caster is higher there only while the sun is within about 6 degrees of the
// receiver's normal or 5 of the caster's own plane; its seam then stays partly lit. Both
// limits are angles, so a finer map does not move them.
const ENGINE_CONTACT_LOW: f32 = 0.02;
const ENGINE_CONTACT_HIGH: f32 = 32.0;
// Largest lean of the caster away from the receiver's normal, as a tangent (52 degrees), and
// the farthest its foot may lie to the side of the place read. A slab above the receiver has
// a foot far away or none.
const ENGINE_CONTACT_LEAN: f32 = 1.3;
const ENGINE_CONTACT_SIDE: f32 = 6.0;
// Tolerance for rounding of a point on the seam itself.
const ENGINE_CONTACT_EPSILON: f32 = 0.003;

// Visibility (0 or 1, between them where the test fades out) of the sun, the first
// directional light, past a caster that meets the surface at `world`. `facing` is any
// normal of the surface's plane, cross(dpdx(world), dpdy(world)), and `v` the direction
// toward the viewer, which chooses its side. Multiply the sun's shadow with the result, for
// a surface that casts the shape it shows. 1 without a sun or its shadow map.
// Only the cascade that holds the point is read; at the end of the last one the test fades
// out with the shadow. A lit surface is never ahead of itself, so
// the test needs no bias, and the lit side of a caster stays lit.
fn engine_sun_contact(world: vec3<f32>, facing: vec3<f32>, v: vec3<f32>) -> f32 {
    if engine_lights.counts.y == 0u || engine_lights.lights[0].shadow_index < 0 {
        return 1.0;
    }
    let sun = engine_lights.lights[0].direction;
    // At most four cascades: count the ends the point lies beyond.
    let start = u32(engine_lights.lights[0].shadow_index);
    let last = u32(engine_lights.lights[0].params.x) - 1u;
    let view_depth = engine_view_depth(world);
    let beyond = u32(view_depth > engine_shadows[start].range.w)
        + u32(view_depth > engine_shadows[start + min(1u, last)].range.w)
        + u32(view_depth > engine_shadows[start + min(2u, last)].range.w);
    let shadow = engine_shadows[start + min(beyond, last)];
    // The last cascade fades out, as in engine_shadow_map_visibility.
    let band = engine_lights.lights[0].params.y * (shadow.range.w - shadow.range.z);
    let fade = clamp((view_depth - shadow.range.w + band) / max(band, 0.000001), 0.0, 1.0) * f32(beyond >= last);

    // The axes of the map in the world, u to the right and v down, and the receiver's plane.
    let rows = transpose(shadow.clip_from_world);
    let normal = facing * select(-1.0, 1.0, dot(facing, v) >= 0.0) / max(length(facing), 1e-18);
    let cosine = dot(normal, sun);
    let slope = vec2<f32>(dot(normal, normalize(rows[0].xyz)), -dot(normal, normalize(rows[1].xyz)));
    let sine = max(length(slope), 0.000001);
    // Unit direction on the map toward the parts of the receiver farther from the sun.
    let behind = slope / sine;

    // The point, and the first of the four texels around the place read, in texels.
    let clip = shadow.clip_from_world * vec4<f32>(world, 1.0);
    let page = f32(textureDimensions(engine_shadow_atlas).x);
    let size = shadow.rect.z * page;
    let point = (clip.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5)) * size - vec2<f32>(0.5);
    let texel = clamp(floor(point + behind * ENGINE_CONTACT_DISTANCE), vec2<f32>(0.0), vec2<f32>(size - 2.0));
    let origin = vec2<i32>(round(shadow.rect.xy * page) + texel);
    let layer = i32(shadow.rect.w);
    let stored = vec4<f32>(
        textureLoad(engine_shadow_atlas, origin, layer, 0),
        textureLoad(engine_shadow_atlas, origin + vec2<i32>(1, 0), layer, 0),
        textureLoad(engine_shadow_atlas, origin + vec2<i32>(0, 1), layer, 0),
        textureLoad(engine_shadow_atlas, origin + vec2<i32>(1, 1), layer, 0),
    );
    // How far the four surfaces lie from the point: on the map, and toward the sun.
    let x = texel.x - point.x + vec4<f32>(0.0, 1.0, 0.0, 1.0);
    let y = texel.y - point.y + vec4<f32>(0.0, 0.0, 1.0, 1.0);
    let toward = (vec4<f32>(clip.z) - stored) * ((shadow.range.y - shadow.range.x) / shadow.bias.z);

    // Their heights above the receiver, and the plane through them: `toward` changes by
    // `rise` per texel and is `cover` at the point itself.
    let heights = (x * behind.x + y * behind.y) * sine + toward * cosine;
    let low = min(min(heights.x, heights.y), min(heights.z, heights.w));
    let rise = 0.5 * vec2<f32>(
        toward.y - toward.x + toward.w - toward.z,
        toward.z - toward.x + toward.w - toward.y,
    );
    let twist = abs(toward.x + toward.w - toward.y - toward.z);
    let flat_twist = 0.3 * (sqrt(1.0 + rise.x * rise.x) + sqrt(1.0 + rise.y * rise.y));
    let cover = 0.25 * dot(toward, vec4<f32>(1.0)) - rise.x * 0.25 * dot(x, vec4<f32>(1.0))
        - rise.y * 0.25 * dot(y, vec4<f32>(1.0));

    // The caster's normal along the receiver toward the sun, across that, and along the
    // receiver's normal; `level` is its length on the receiver.
    let along = dot(rise, behind);
    let ahead = sine + along * cosine;
    let level = max(length(vec2<f32>(ahead, rise.y * behind.x - rise.x * behind.y)), 0.000001);
    let lean = abs(cosine - along * sine) / level;
    // Distance from the point to the caster's foot, positive when it lies toward the sun.
    let foot = cover / level;
    let height = ENGINE_CONTACT_DISTANCE * sine + (cover + along * ENGINE_CONTACT_DISTANCE) * cosine;
    let covered = view_depth <= shadow.range.w && cosine > 0.0 && sine > 0.01
        && low > ENGINE_CONTACT_LOW && twist <= flat_twist
        && ahead > 0.0 && foot >= -ENGINE_CONTACT_EPSILON
        && lean <= ENGINE_CONTACT_LEAN && lean * height <= ENGINE_CONTACT_SIDE;

    // Farther behind the caster the filter finds it, and one high above the receiver need
    // not stand on it.
    let reach = 4.0 * (max(shadow.sampling.y, 1.0) + 1.0);
    let past = max(
        smoothstep(reach, 1.5 * reach, foot * cosine),
        smoothstep(ENGINE_CONTACT_HIGH, 1.5 * ENGINE_CONTACT_HIGH, low),
    );
    return select(1.0, mix(past, 1.0, fade), covered);
}
