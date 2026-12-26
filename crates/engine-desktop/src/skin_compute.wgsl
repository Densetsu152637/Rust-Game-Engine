// All records consist of 16-byte columns. Palette normals use inverse transpose.
struct Vertex {
    position: vec4f,
    normal: vec4f,
    joints: vec4f,
    weights: vec4f,
}
struct Joint {
    position: mat4x4f,
    normal: mat4x4f,
}
struct Pose {
    position: vec4f,
    normal: vec4f,
}
@group(0) @binding(0) var<storage, read> vertices: array<Vertex>;
@group(0) @binding(1) var<storage, read> palette: array<Joint>;
@group(0) @binding(2) var<storage, read_write> poses: array<Pose>;

@compute @workgroup_size(64)
fn deform(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&vertices) { return; }
    let vertex = vertices[id.x];
    var p = vec4f(0.0);
    var n = vec4f(0.0);
    for (var k = 0u; k < 4u; k++) {
        let index = u32(vertex.joints[k]);
        let weight = vertex.weights[k];
        if weight > 0.0 && index < arrayLength(&palette) {
            let joint = palette[index];
            p += (joint.position * vertex.position) * weight;
            n += (joint.normal * vertex.normal) * weight;
        }
    }
    // The host applies the reference normalize_or_zero after checking for overflow.
    poses[id.x] = Pose(p, n);
}
