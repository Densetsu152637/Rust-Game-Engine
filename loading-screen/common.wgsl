// Farwake: first light. Coordinates are measured in screen heights.
struct Camera { view_projection: mat4x4<f32> }
@group(0) @binding(0) var<uniform> camera: Camera;
@vertex fn vs_main(@location(0) p: vec2f) -> @builtin(position) vec4f {
    return vec4f(p, 0., 1.);
}
fn hash(p: vec2f) -> f32 {
    var v = fract(vec3f(p.xyx)*vec3f(.1031,.1030,.0973));
    v += dot(v,v.yzx+33.33);
    return fract((v.x+v.y)*v.z);
}
fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f*f*(3.-2.*f);
    return mix(mix(hash(i),hash(i+vec2f(1,0)),u.x),
               mix(hash(i+vec2f(0,1)),hash(i+vec2f(1)),u.x),u.y);
}
fn fbm(p: vec2f) -> f32 {
    var q = p;
    var a = .51;
    var v = 0.;
    for(var i=0;i<7;i++){
        v += a*noise(q);
        q = mat2x2f(1.69,1.17,-1.17,1.69)*q+vec2f(8.13,3.26);
        a *= .5;
    }
    return v;
}
fn stars(p: vec2f, time:f32) -> vec3f {
    var c = vec3f(0.);
    for(var i=0;i<3;i++){
        let q = p*(48.+f32(i)*48.)+f32(i)*15.;
        let id = floor(q);
        let seed = hash(id);
        let d = (fract(q)-.16-.68*vec2f(hash(id+6.), hash(id+13.)))/(1.+f32(i));
        let r = length(d);
        let light = (.8+.2*sin(seed*530.+time*1.7))*smoothstep(.94,1.,seed);
        c += vec3f(.74,.87,1.)*light*(.69*exp(-r*r*1240.)+.1*exp(-r*16.));
    }
    return c;
}
