// A moonlit mountain pass. Replace this function with your own scene.
// p is in screen heights, y points up, t is elapsed seconds.
fn scenery(p:vec2f, t:f32) -> vec3f {
    let moon = p-vec2f(-.36,.29+.006*t);
    var c = mix(vec3f(.25,.35,.45),vec3f(.018,.038,.094),smoothstep(-.14,.38,p.y));
    c += vec3f(.28,.39,.5)*exp(-length(moon)*9.);
    c += vec3f(.36,.42,.48)*(1.-smoothstep(.028,.029,length(moon)));
    c += stars(p,t)*.62;
    c = mix(c,vec3f(.07,.12,.21),smoothstep(.5,.83,fbm(p*vec2f(2.,13.)-vec2f(t*.013,0.)))*.76);
    for(var i=0; i<5; i++){
        let k = f32(i);
        let x = p.x+.002*t*k;
        let q = vec2f(x*3.+9.*k,34.+k);
        let slope = .48*abs(x+.12*sin(6.*x+k))-.12*k;
        let ridge = slope+.36*(fbm(q)-.49);
        let h = ridge-p.y;
        let rock = fbm(vec2f(33.*x-12.*p.y,5.*p.y)+k*11.);
        let snow = smoothstep(.23,.68,rock-.81*h+.15*noise(q*13.));
        let face = clamp(1.9*(fbm(q+vec2f(.023,0.))-fbm(q))+.31,0.,1.);
        let cold = vec3f(.009,.020,.05)+vec3f(.41,.55,.71)*snow*face;
        let fog = (.33-.069*k)*(.7+.7*fbm(p*vec2f(4.,15.)+vec2f(t*.04,k)));
        c = mix(c,cold+vec3f(.46,.66,.89)*fog,smoothstep(-.0007,.0007,h));
    }
    return c;
}
