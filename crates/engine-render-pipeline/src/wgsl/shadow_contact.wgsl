// engine::shadow_contact - shadows where a caster meets the receiver.
// The filter of engine::lighting reads the map over an area of texels, and compares
// closer to the light than the receiver is. Where a surface without thickness stands
// on the receiver, both reach past it: the part of the area beyond the seam and the
// comparison in front of the caster find light, and a lit line follows the seam.
// This module asks the map a different question: does a caster stand on the receiver
// between this point and the light?
// The importing module must define engine_shadow_filtered.

// Distances from the receiver, in shadow texels away from the light, at which the
// map is read. The first keeps the four texels around the reading on the caster
// where the seam runs across the light, the second where it runs at an angle.
const ENGINE_CONTACT_NEAR: f32 = 1.5;
const ENGINE_CONTACT_FAR: f32 = 3.0;
// Smallest height above the receiver of a caster, in shadow texels.
const ENGINE_CONTACT_HEIGHT: f32 = 0.02;
// Tolerance for rounding of a point on the seam itself, in shadow texels.
const ENGINE_CONTACT_EPSILON: f32 = 0.001;

// A receiver in one shadow view. The axes give world offsets from the view's clip
// coordinates before the division by w.
struct EngineContact {
    index: u32,
    world: vec3<f32>,
    normal: vec3<f32>,
    // Clip coordinates, with the distance along `forward` from the light's near side
    // or, in a perspective view, from the light in w.
    clip: vec4<f32>,
    right: vec3<f32>,
    up: vec3<f32>,
    forward: vec3<f32>,
    // Along the receiver toward the light.
    ahead: vec3<f32>,
    // Across the light, toward the side of the receiver farther from the light.
    behind: vec3<f32>,
    // Cosine between the normal and the light.
    cosine: f32,
    // World size of a shadow texel at the receiver.
    texel: f32,
}

// Tile coordinates (0 to 1) of the place `distance` texels behind the receiver.
fn engine_contact_place(contact: EngineContact, distance: f32) -> vec2<f32> {
    let world = contact.world + contact.behind * (distance * contact.texel);
    let clip = engine_shadows[contact.index].clip_from_world * vec4<f32>(world, 1.0);
    return clip.xy / clip.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
}

// Whether a texel at `place` holds a surface closer to the light than the receiver. A
// caster ahead of the receiver always does at a place behind it, so one comparison
// settles most of a lit scene.
fn engine_contact_possible(contact: EngineContact, place: vec2<f32>) -> bool {
    let shadow = engine_shadows[contact.index];
    let half_texel = vec2<f32>(0.5 / (shadow.rect.z * f32(textureDimensions(engine_shadow_atlas).x)));
    if any(place < half_texel) || any(place >= vec2<f32>(1.0) - half_texel) {
        return false;
    }
    let reference = engine_shadow_raw(shadow, max(contact.clip.w, shadow.range.x + 0.000001));
    return textureSampleCompareLevel(engine_shadow_atlas, engine_shadow_sampler,
        shadow.rect.xy + place * shadow.rect.z, i32(shadow.rect.w), reference) < 1.0;
}

// Visibility (0 or 1, between them where the test fades out) past a caster found at
// `place`: one that all four texels around it show, standing upright on the receiver.
// Seen along the normal those four lie on one line, where those of a slab above the
// receiver span an area. The caster shadows the receiver when its foot on the
// receiver's plane lies ahead, toward the light. A lit surface never lies ahead of
// itself, so the test needs no bias, and the lit side of a caster stays lit.
fn engine_contact_visibility(contact: EngineContact, place: vec2<f32>) -> f32 {
    let shadow = engine_shadows[contact.index];
    let perspective = shadow.bias.w > 0.5;
    let page = f32(textureDimensions(engine_shadow_atlas).x);
    let size = shadow.rect.z * page;
    let first = floor(place * size - vec2<f32>(0.5));
    let part = place * size - vec2<f32>(0.5) - first;
    let origin = vec2<i32>(round(shadow.rect.xy * page)) + vec2<i32>(first);
    let layer = i32(shadow.rect.w);
    // Written out: the same in a loop over an array lost the device in the lit material
    // (NVIDIA RTX 5080, Vulkan).
    let depth = vec4<f32>(
        engine_shadow_linear(shadow, textureLoad(engine_shadow_atlas, origin, layer, 0)),
        engine_shadow_linear(shadow, textureLoad(engine_shadow_atlas, origin + vec2<i32>(1, 0), layer, 0)),
        engine_shadow_linear(shadow, textureLoad(engine_shadow_atlas, origin + vec2<i32>(0, 1), layer, 0)),
        engine_shadow_linear(shadow, textureLoad(engine_shadow_atlas, origin + vec2<i32>(1, 1), layer, 0)),
    );
    // Offsets of the four surfaces from the receiver along the axes of the view.
    let scale = select(vec4<f32>(1.0), depth, perspective);
    let corner = (first + vec2<f32>(0.5)) / size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let step = 2.0 / size;
    let x = (corner.x + vec4<f32>(0.0, step, 0.0, step)) * scale - contact.clip.x;
    let y = (corner.y - vec4<f32>(0.0, 0.0, step, step)) * scale - contact.clip.y;
    let z = depth - contact.clip.w;
    // The same, in texels, along the receiver toward the light, across that and along
    // the normal.
    let across = cross(contact.normal, contact.ahead);
    let axes = mat3x3<f32>(contact.right, contact.up, contact.forward);
    let to_ahead = contact.ahead * axes / contact.texel;
    let to_side = across * axes / contact.texel;
    let to_height = contact.normal * axes / contact.texel;
    let feet = x * to_ahead.x + y * to_ahead.y + z * to_ahead.z;
    let sides = x * to_side.x + y * to_side.y + z * to_side.z;
    let heights = x * to_height.x + y * to_height.y + z * to_height.z;
    let low = min(min(heights.x, heights.y), min(heights.z, heights.w));
    // A surface parallel to the receiver spreads by two texel areas or more.
    let spread = abs((feet.w - feet.x) * (sides.z - sides.y) - (sides.w - sides.x) * (feet.z - feet.y));
    let ahead = mix(mix(feet.x, feet.y, part.x), mix(feet.z, feet.w, part.x), part.y);
    if low < ENGINE_CONTACT_HEIGHT || spread > 0.4 || ahead < -ENGINE_CONTACT_EPSILON {
        return 1.0;
    }
    // Farther behind the caster the filter finds it (twice the filter's reach leaves
    // room for seams at an angle to the light), and one high above the receiver does not
    // stand on it.
    let reach = 3.0 * (max(shadow.sampling.y, 1.0) + 1.0);
    return max(smoothstep(reach, 1.5 * reach, ahead * contact.cosine), smoothstep(16.0, 24.0, low));
}

// Visibility of `world` (normal `n`) in shadow view `index` past casters standing on
// the receiver: 0 behind one, 1 elsewhere, for a point without a normal and for a
// surface that faces the light squarely or not at all.
fn engine_shadow_contact(index: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let shadow = engine_shadows[index];
    let perspective = shadow.bias.w > 0.5;
    let rows = transpose(shadow.clip_from_world);
    var contact: EngineContact;
    contact.index = index;
    contact.world = world;
    contact.normal = n;
    contact.clip = shadow.clip_from_world * vec4<f32>(world, 1.0);
    contact.right = rows[0].xyz / dot(rows[0].xyz, rows[0].xyz);
    contact.up = rows[1].xyz / dot(rows[1].xyz, rows[1].xyz);
    var light: vec3<f32>;
    if perspective {
        contact.forward = rows[3].xyz;
        contact.texel = shadow.bias.z * max(contact.clip.w, shadow.range.x);
        light = -normalize(contact.right * contact.clip.x + contact.up * contact.clip.y
            + contact.forward * contact.clip.w);
    } else {
        contact.forward = normalize(rows[2].xyz);
        contact.texel = shadow.bias.z;
        contact.clip.w = engine_shadow_linear(shadow, contact.clip.z);
        light = -contact.forward;
    }
    contact.cosine = dot(n, light);
    let sine = sqrt(max(1.0 - contact.cosine * contact.cosine, 0.0));
    if contact.cosine <= 0.0 || sine < 0.01 {
        return 1.0;
    }
    contact.ahead = (light - n * contact.cosine) / sine;
    contact.behind = (n - light * contact.cosine) / sine;
    let near = engine_contact_place(contact, ENGINE_CONTACT_NEAR);
    if !engine_contact_possible(contact, near) {
        return 1.0;
    }
    let visibility = engine_contact_visibility(contact, near);
    let far = engine_contact_place(contact, ENGINE_CONTACT_FAR);
    if visibility <= 0.0 || !engine_contact_possible(contact, far) {
        return visibility;
    }
    return min(visibility, engine_contact_visibility(contact, far));
}

// Visibility (0 shadowed .. 1 lit) of `world` (normal `n`) in one shadow view. Points
// outside the view are lit.
fn engine_shadow_view_visibility(index: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let visibility = engine_shadow_filtered(index, world, n);
    if visibility <= 0.0 {
        return 0.0;
    }
    return visibility * engine_shadow_contact(index, world, n);
}
