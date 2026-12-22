// engine.particles pool upkeep: floating-origin translation, compaction of the
// live slots into a draw list with its indirect arguments, and the back-to-front
// sort of that list. Mirrors particles/order.rs (docs/rendering-particles.md).

struct Order {
    // xyz translation of live particles, w unused.
    shift: vec4<f32>,
    // Row 2 of the view's world-to-view matrix: its dot product with
    // vec4(position, 1) is the view-space z (negative in front of the camera).
    view_z: vec4<f32>,
    // x pool capacity, y blocks of 64 slots.
    counts: vec4<u32>,
}

// A slot is alive exactly when lifetime > 0.
struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
}

// The four words of a non-indexed indirect draw.
struct DrawArgs {
    vertex_count: u32,
    instance_count: u32,
    first_vertex: u32,
    first_instance: u32,
}

struct SortStep {
    // x elements merged by one run of the step, a power of two of at least 128.
    height: vec4<u32>,
}

@group(0) @binding(0) var<uniform> order: Order;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
// x sort key, y pool slot. The first instance_count entries are the draw list.
@group(0) @binding(2) var<storage, read_write> entries: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read_write> args: DrawArgs;
// Live slots per block, then the live slots before the block.
@group(0) @binding(4) var<storage, read_write> blocks: array<u32>;
@group(1) @binding(0) var<uniform> sort_step: SortStep;

// Sorts after every live entry; its slot is outside every pool.
const DEAD_ENTRY: vec2<u32> = vec2<u32>(0xffffffffu, 0xffffffffu);
const BILLBOARD_VERTICES: u32 = 6u;

var<workgroup> alive_mask: array<atomic<u32>, 2>;
var<workgroup> window: array<vec2<u32>, 64>;

fn slot_alive(slot: u32) -> bool {
    if slot >= order.counts.x {
        return false;
    }
    return particles[slot].lifetime > 0.0;
}

fn mark_alive(alive: bool, lane: u32) {
    if alive {
        atomicOr(&alive_mask[lane >> 5u], 1u << (lane & 31u));
    }
}

@compute @workgroup_size(64)
fn translate(@builtin(global_invocation_id) id: vec3<u32>) {
    if slot_alive(id.x) {
        particles[id.x].position = particles[id.x].position + order.shift.xyz;
    }
}

@compute @workgroup_size(64)
fn count_live(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) block: vec3<u32>,
) {
    mark_alive(slot_alive(id.x), lane);
    workgroupBarrier();
    if lane == 0u {
        blocks[block.x] = countOneBits(atomicLoad(&alive_mask[0])) + countOneBits(atomicLoad(&alive_mask[1]));
    }
}

@compute @workgroup_size(1)
fn sum_blocks() {
    var total = 0u;
    for (var block = 0u; block < order.counts.y; block++) {
        let live = blocks[block];
        blocks[block] = total;
        total += live;
    }
    args = DrawArgs(BILLBOARD_VERTICES, total, 0u, 0u);
}

// Live slots in slot order, then dead entries up to the end of the pool.
@compute @workgroup_size(64)
fn compact_live(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
    @builtin(workgroup_id) block: vec3<u32>,
) {
    let alive = slot_alive(id.x);
    mark_alive(alive, lane);
    workgroupBarrier();
    if alive {
        let before = (1u << (lane & 31u)) - 1u;
        var rank = countOneBits(atomicLoad(&alive_mask[lane >> 5u]) & before);
        if lane >= 32u {
            rank += countOneBits(atomicLoad(&alive_mask[0]));
        }
        entries[blocks[block.x] + rank] = vec2<u32>(0u, id.x);
    }
    if id.x >= args.instance_count {
        entries[id.x] = DEAD_ENTRY;
    }
}

// Ascending keys are ascending view-space z: the farthest particle first.
fn depth_key(z: f32) -> u32 {
    let bits = bitcast<u32>(z);
    let key = select(bits | 0x80000000u, ~bits, (bits & 0x80000000u) != 0u);
    return min(key, 0xfffffffeu);
}

@compute @workgroup_size(64)
fn set_keys(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= args.instance_count {
        entries[id.x] = DEAD_ENTRY;
        return;
    }
    let slot = entries[id.x].y;
    let z = dot(order.view_z, vec4<f32>(particles[slot].position, 1.0));
    entries[id.x] = vec2<u32>(depth_key(z), slot);
}

// Equal depths keep slot order, so the result does not depend on the input order.
fn out_of_order(a: vec2<u32>, b: vec2<u32>) -> bool {
    return b.x < a.x || (b.x == a.x && b.y < a.y);
}

// The elements pair `t` compares: mirrored in its run of `height` elements.
fn flip_pair(t: u32, height: u32) -> vec2<u32> {
    let reach = height / 2u;
    let base = (t / reach) * height;
    let offset = t % reach;
    return vec2<u32>(base + offset, base + height - 1u - offset);
}

// The elements pair `t` compares: half a run of `height` elements apart.
fn disperse_pair(t: u32, height: u32) -> vec2<u32> {
    let reach = height / 2u;
    let first = (t / reach) * height + t % reach;
    return vec2<u32>(first, first + reach);
}

fn exchange_window(pair: vec2<u32>) {
    let a = window[pair.x];
    let b = window[pair.y];
    if out_of_order(a, b) {
        window[pair.x] = b;
        window[pair.y] = a;
    }
}

fn exchange_entries(pair: vec2<u32>) {
    let a = entries[pair.x];
    let b = entries[pair.y];
    if out_of_order(a, b) {
        entries[pair.x] = b;
        entries[pair.y] = a;
    }
}

fn disperse_window(lane: u32, first_height: u32) {
    for (var height = first_height; height >= 2u; height = height / 2u) {
        if lane < 32u {
            exchange_window(disperse_pair(lane, height));
        }
        workgroupBarrier();
    }
}

@compute @workgroup_size(64)
fn sort_windows(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    window[lane] = entries[id.x];
    workgroupBarrier();
    for (var height = 2u; height <= 64u; height = height * 2u) {
        if lane < 32u {
            exchange_window(flip_pair(lane, height));
        }
        workgroupBarrier();
        disperse_window(lane, height / 2u);
    }
    entries[id.x] = window[lane];
}

@compute @workgroup_size(64)
fn disperse_windows(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    window[lane] = entries[id.x];
    workgroupBarrier();
    disperse_window(lane, 64u);
    entries[id.x] = window[lane];
}

@compute @workgroup_size(64)
fn flip(@builtin(global_invocation_id) id: vec3<u32>) {
    exchange_entries(flip_pair(id.x, sort_step.height.x));
}

@compute @workgroup_size(64)
fn disperse(@builtin(global_invocation_id) id: vec3<u32>) {
    exchange_entries(disperse_pair(id.x, sort_step.height.x));
}
