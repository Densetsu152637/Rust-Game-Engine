// engine::shadow_contact - shadows where a caster meets the receiver.
// The filter of engine::lighting reads the map over an area of texels, and compares
// closer to the light than the receiver is. Where a surface without thickness stands
// on the receiver, both reach past it: the part of the area beyond the seam and the
// comparison in front of the caster find light, and a lit line follows the seam.
// This module asks the map a different question: does a caster that meets the receiver
// between this point and the light cover it?
// Only a surface that knows its own plane can ask it, so a fragment shader opts in with
// engine_set_receiver; without that call the filter alone decides.
// The importing module must define engine_shadow_filtered.

// Distances from the receiver, in shadow texels away from the light, at which the
// map is read. The first keeps the four texels around the reading on the caster
// where the seam runs across the light, the second where it runs at an angle.
const ENGINE_CONTACT_NEAR: f32 = 1.5;
const ENGINE_CONTACT_FAR: f32 = 3.0;
// Smallest height above the receiver of a caster, in shadow texels.
const ENGINE_CONTACT_HEIGHT: f32 = 0.02;
// Tolerance for rounding of a point on the seam itself, in shadow texels.
const ENGINE_CONTACT_EPSILON: f32 = 0.003;
// Largest lean of a caster away from the receiver's normal, as a tangent (52 degrees),
// and the farthest its foot may lie to the side of the place read, in shadow texels. A
// slab above the receiver has a foot far away or none.
const ENGINE_CONTACT_LEAN: f32 = 1.3;
const ENGINE_CONTACT_SIDE: f32 = 3.0;
// Largest height of a caster above the receiver, per texel of the distance read. It keeps
// casters high above the receiver out. A standing caster is higher there only under a light
// within about 6 degrees of the receiver's normal or 5 of the caster's own plane; its seam
// then stays partly lit. Both limits are angles, so a finer map does not move them.
const ENGINE_CONTACT_RISE: f32 = 10.7;

// Unit normal of the plane of the fragment's surface; zero (the default) without one.
var<private> engine_receiver_normal: vec3<f32>;

// Tells the shadow lookups of this fragment the plane of the surface it lies on, from
// the screen-space derivatives of its world position. `n` is the surface's normal before
// a normal map: it chooses the side, and replaces the derived normal where the two agree
// but for rounding. Call it for surfaces that cast the shape they show, before the
// lighting functions. Not for cards that stand for something else.
fn engine_set_receiver(n: vec3<f32>, world_dx: vec3<f32>, world_dy: vec3<f32>) {
    let derived = cross(world_dx, world_dy);
    let size = length(derived);
    if size < 1e-18 {
        engine_receiver_normal = vec3<f32>(0.0);
        return;
    }
    let agreement = dot(derived, n) / size;
    let normal = derived * select(-1.0, 1.0, agreement >= 0.0) / size;
    engine_receiver_normal = select(normal, n, abs(agreement) > 0.99999);
}

// A receiver in one shadow view. The axes give world offsets from the view's clip
// coordinates before the division by w.
struct EngineContact {
    index: u32,
    world: vec3<f32>,
    // Of the receiver's plane, not of its shading.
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
    // Cosine and sine of the angle between the normal and the light.
    cosine: f32,
    sine: f32,
    // World size of a shadow texel at the receiver.
    texel: f32,
}

// What the map holds `distance` texels behind the receiver. x: visibility (0 or 1,
// between them where the test fades out) past a caster found there. y: how many of the
// four texels around that place hold surfaces above the receiver's plane.
// A caster is found when all four do and lie on one plane that is upright enough to
// meet the receiver nearby. It covers the point when that meeting line, its foot, lies
// ahead, toward the light. A lit surface never lies ahead of itself, so the test needs
// no bias, and the lit side of a caster stays lit.
fn engine_contact_read(contact: EngineContact, distance: f32) -> vec2<f32> {
    let shadow = engine_shadows[contact.index];
    let perspective = shadow.bias.w > 0.5;
    let q = shadow.clip_from_world * vec4<f32>(contact.world + contact.behind * (distance * contact.texel), 1.0);
    let page = f32(textureDimensions(engine_shadow_atlas).x);
    let size = shadow.rect.z * page;
    let wanted = (q.xy / max(q.w, 0.000001) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5)) * size - vec2<f32>(0.5);
    // The faces around a point light keep a margin for the filter only; a place just
    // outside moves to the edge of the tile.
    let place = clamp(wanted, vec2<f32>(0.0), vec2<f32>(size - 1.001));
    if !(all(abs(wanted - place) <= vec2<f32>(4.0))) {
        return vec2<f32>(1.0, 0.0);
    }
    let first = floor(place);
    let part = place - first;
    let origin = vec2<i32>(round(shadow.rect.xy * page)) + vec2<i32>(first);
    let layer = i32(shadow.rect.w);
    // Written out: a loop over a local array here lost the device in the lit material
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
    // The same, in texels: along the receiver toward the light, across that, and along
    // the receiver's normal.
    let axes = mat3x3<f32>(contact.right, contact.up, contact.forward);
    let to_ahead = contact.ahead * axes / contact.texel;
    let to_side = cross(contact.normal, contact.ahead) * axes / contact.texel;
    let to_height = contact.normal * axes / contact.texel;
    let ahead = x * to_ahead.x + y * to_ahead.y + z * to_ahead.z;
    let side = x * to_side.x + y * to_side.y + z * to_side.z;
    let height = x * to_height.x + y * to_height.y + z * to_height.z;
    let above = dot(select(vec4<f32>(0.0), vec4<f32>(1.0), height > vec4<f32>(ENGINE_CONTACT_HEIGHT)), vec4<f32>(1.0));
    if above < 4.0 {
        return vec2<f32>(1.0, above);
    }
    // The caster's plane, from the mean edges of the four; on a plane the four form a
    // parallelogram.
    let p0 = vec3<f32>(ahead.x, side.x, height.x);
    let p1 = vec3<f32>(ahead.y, side.y, height.y);
    let p2 = vec3<f32>(ahead.z, side.z, height.z);
    let p3 = vec3<f32>(ahead.w, side.w, height.w);
    let u = 0.5 * (p1 - p0 + p3 - p2);
    let v = 0.5 * (p2 - p0 + p3 - p1);
    let twist = length(p0 + p3 - p1 - p2);
    let across = cross(u, v);
    let normal = across * select(-1.0, 1.0, across.x >= 0.0);
    let level = length(normal.xy);
    if level < 0.000001 || twist > 0.3 * (length(u) + length(v)) || abs(normal.z) > ENGINE_CONTACT_LEAN * level {
        return vec2<f32>(1.0, above);
    }
    // Distance on the receiver from the point to the caster's foot, at right angles to it,
    // positive when it lies ahead.
    let found = mix(mix(p0, p1, part.x), mix(p2, p3, part.x), part.y);
    let foot = dot(normal, found) / level;
    // A plane flatter than the light rises behind the point instead of covering it.
    if foot < -ENGINE_CONTACT_EPSILON || abs(normal.z) * found.z > ENGINE_CONTACT_SIDE * level
        || normal.x * contact.sine + normal.z * contact.cosine < 0.02 * level {
        return vec2<f32>(1.0, above);
    }
    // Farther behind the caster the filter finds it (twice the filter's reach leaves
    // room for seams at an angle to the light), and one high above the receiver need not
    // stand on it.
    let reach = 3.0 * (max(shadow.sampling.y, 1.0) + 1.0);
    let low = min(min(height.x, height.y), min(height.z, height.w));
    let rise = ENGINE_CONTACT_RISE * distance;
    let past = max(smoothstep(reach, 1.5 * reach, foot * contact.cosine), smoothstep(rise, 1.5 * rise, low));
    return vec2<f32>(past, above);
}

// Visibility of `world` (shading normal `n`) in shadow view `index` past casters that
// meet the receiver: 0 behind one, 1 elsewhere. Also 1 without engine_set_receiver, for a
// shading normal far from the receiver's plane, as on foliage cards, and for a surface
// that faces the light squarely or not at all.
fn engine_shadow_contact(index: u32, world: vec3<f32>, n: vec3<f32>) -> f32 {
    if dot(n, engine_receiver_normal) < 0.5 {
        return 1.0;
    }
    let shadow = engine_shadows[index];
    let perspective = shadow.bias.w > 0.5;
    let rows = transpose(shadow.clip_from_world);
    var contact: EngineContact;
    contact.index = index;
    contact.world = world;
    contact.normal = engine_receiver_normal;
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
    contact.cosine = dot(contact.normal, light);
    contact.sine = sqrt(max(1.0 - contact.cosine * contact.cosine, 0.0));
    if contact.cosine <= 0.0 || contact.sine < 0.01 {
        return 1.0;
    }
    contact.ahead = (light - contact.normal * contact.cosine) / contact.sine;
    contact.behind = (contact.normal - light * contact.cosine) / contact.sine;
    let near = engine_contact_read(contact, ENGINE_CONTACT_NEAR);
    // Nothing rises here, or the caster is found: the second reading adds nothing.
    if near.y < 1.0 || near.x <= 0.0 {
        return near.x;
    }
    return min(near.x, engine_contact_read(contact, ENGINE_CONTACT_FAR).x);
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
