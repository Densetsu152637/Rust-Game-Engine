// Intermediate sky has a small horizontal guard band for displaced reflections.
@fragment fn fs_main(@builtin(position) frag:vec4f)->@location(0) vec4f {
    let t = camera.view_projection[0][0];
    let size = camera.view_projection[0].yz;
    let p = vec2f((frag.x-camera.view_projection[0].w)/size.y-.5*size.x/size.y,
                  .535-frag.y/size.y);
    // Keep highlight headroom in the sRGB attachment. Sampling decodes to linear.
    return vec4f(heavens(p,t,elevation(t))*.5,1.);
}
fn sample_sky(p:vec2f,t:f32,sun:f32)->vec3f {
    return heavens(p,t,sun);
}
