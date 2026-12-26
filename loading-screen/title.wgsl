fn segment(p:vec2f,a:vec2f,b:vec2f)->f32 { let q=p-a; let v=b-a; return length(q-v*clamp(dot(q,v)/dot(v,v),0.,1.)); }
fn brand(p:vec2f)->f32 {
    var d=2.;
    d=min(d,segment(p,vec2f(-4.370,-0.500),vec2f(-4.370,0.500)));
    d=min(d,segment(p,vec2f(-4.370,0.500),vec2f(-3.630,0.500)));
    d=min(d,segment(p,vec2f(-4.370,0.030),vec2f(-3.790,0.030)));
    d=min(d,segment(p,vec2f(-3.080,-0.500),vec2f(-2.645,0.500)));
    d=min(d,segment(p,vec2f(-2.645,0.500),vec2f(-2.210,-0.500)));
    d=min(d,segment(p,vec2f(-2.910,-0.110),vec2f(-2.380,-0.110)));
    d=min(d,segment(p,vec2f(-1.710,-0.500),vec2f(-1.710,0.500)));
    d=min(d,segment(p,vec2f(-1.710,0.500),vec2f(-1.255,0.500)));
    d=min(d,segment(p,vec2f(-1.255,0.010),vec2f(-1.710,0.010)));
    d=min(d,segment(p,vec2f(-1.320,0.010),vec2f(-0.920,-0.500)));
    d=min(d,segment(p,vec2f(-0.520,0.500),vec2f(-0.260,-0.500)));
    d=min(d,segment(p,vec2f(-0.260,-0.500),vec2f(0.020,0.260)));
    d=min(d,segment(p,vec2f(0.020,0.260),vec2f(0.300,-0.500)));
    d=min(d,segment(p,vec2f(0.300,-0.500),vec2f(0.560,0.500)));
    d=min(d,segment(p,vec2f(0.910,-0.500),vec2f(1.345,0.500)));
    d=min(d,segment(p,vec2f(1.345,0.500),vec2f(1.780,-0.500)));
    d=min(d,segment(p,vec2f(1.080,-0.110),vec2f(1.610,-0.110)));
    d=min(d,segment(p,vec2f(2.280,0.500),vec2f(2.280,-0.500)));
    d=min(d,segment(p,vec2f(2.280,-0.170),vec2f(3.000,0.500)));
    d=min(d,segment(p,vec2f(2.570,0.100),vec2f(3.060,-0.500)));
    d=min(d,segment(p,vec2f(4.360,0.500),vec2f(3.610,0.500)));
    d=min(d,segment(p,vec2f(3.610,0.500),vec2f(3.610,-0.500)));
    d=min(d,segment(p,vec2f(3.610,-0.500),vec2f(4.360,-0.500)));
    d=min(d,segment(p,vec2f(3.610,0.010),vec2f(4.200,0.010)));
    let bowl = p-vec2f(-1.255,.255);
    d=min(d,abs(length(vec2f(max(bowl.x,0.),bowl.y))-.245)+max(0.,-bowl.x));
    return d;
}
fn sub(p:vec2f)->f32 {
    var d=2.;
    d=min(d,segment(p,vec2f(-3.680,0.500),vec2f(-4.430,0.500)));
    d=min(d,segment(p,vec2f(-4.430,0.500),vec2f(-4.430,-0.500)));
    d=min(d,segment(p,vec2f(-4.430,-0.500),vec2f(-3.680,-0.500)));
    d=min(d,segment(p,vec2f(-4.430,0.010),vec2f(-3.840,0.010)));
    d=min(d,segment(p,vec2f(-2.810,-0.500),vec2f(-2.810,0.500)));
    d=min(d,segment(p,vec2f(-2.810,0.500),vec2f(-2.040,-0.500)));
    d=min(d,segment(p,vec2f(-2.040,-0.500),vec2f(-2.040,0.500)));
    d=min(d,segment(p,vec2f(-0.410,-0.190),vec2f(-0.410,-0.030)));
    d=min(d,segment(p,vec2f(-0.410,-0.030),vec2f(-0.740,-0.030)));
    d=min(d,segment(p,vec2f(0.820,-0.500),vec2f(0.820,0.500)));
    d=min(d,segment(p,vec2f(2.050,-0.500),vec2f(2.050,0.500)));
    d=min(d,segment(p,vec2f(2.050,0.500),vec2f(2.820,-0.500)));
    d=min(d,segment(p,vec2f(2.820,-0.500),vec2f(2.820,0.500)));
    d=min(d,segment(p,vec2f(4.420,0.500),vec2f(3.670,0.500)));
    d=min(d,segment(p,vec2f(3.670,0.500),vec2f(3.670,-0.500)));
    d=min(d,segment(p,vec2f(3.670,-0.500),vec2f(4.420,-0.500)));
    d=min(d,segment(p,vec2f(3.670,0.010),vec2f(4.260,0.010)));
    let g=p-vec2f(-.81,0.);
    let radial = g/vec2f(.418,.5);
    if radial.x<.0 || radial.y>.57 || radial.y<-.376 {
        d=min(d,abs(length(radial)-1.)*.46);
    }
    return d;
}
@fragment fn fs_main(@builtin(position) frag:vec4f)->@location(0) vec4f{
    let t = camera.view_projection[0][0];
    let size = camera.view_projection[0].yz;
    let uv = frag.xy/size;
    let p = (uv-vec2f(.5,.535))*vec2f(size.x/size.y,-1.);
    // The backdrop goes fully black at 8 s. Only the brand remains until 9 s.
    let backdrop = 1.-smoothstep(6.95,8.,t);
    var c = vec3f(0.);
    if backdrop > 0. {
        c = scenery(p,t)*backdrop;
    }
    c *= 1.-.48*dot(uv-.5,uv-.5);
    c *= .82+.11*smoothstep(1.,6.,t);
    let intro = smoothstep(1.95,4.8,t);
    let title = p-vec2f(0.,.207-.007*intro);
    let b = brand(title/(.057+.002*intro));
    let e = sub((title+vec2f(0.,.062))/.0125);
    let lines = segment(abs(title+vec2f(0.,.062)),vec2f(.081,0.),vec2f(.128,0.));
    let alpha = smoothstep(2.1,4.5,t-.9*abs(p.x));
    let secondary = smoothstep(3.2,5.35,t);
    c *= 1.-alpha*.31*exp(-title.y*title.y*130.-title.x*title.x*8.);
    c += vec3f(.072,.053,.032)*exp(-b*5.)*alpha;
    let aa = .82/size.y;
    let fill = max((1.-smoothstep(.00149-aa,.00149+aa,b*(.057+.002*intro)))*alpha,
        (1.-smoothstep(.00072-aa,.00072+aa,e*.0125))*secondary);
    c = mix(c,vec3f(.95,.887,.775),fill);
    c += vec3f(.59,.41,.24)*(1.-smoothstep(.00038-aa,.00038+aa,lines))*secondary;
    c += (hash(frag.xy)-.5)*.004*backdrop;
    c = clamp(c,vec3f(0.),vec3f(1.))*smoothstep(0.,1.65,t)*(1.-smoothstep(9.,1199./120.,t));
    return vec4f(select(pow((c+.055)/1.055,vec3f(2.4)),c/12.92,c<=vec3f(.04045)),1.);
}
