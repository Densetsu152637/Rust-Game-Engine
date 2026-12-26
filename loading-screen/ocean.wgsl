fn curtain(p:vec2f,t:f32,phase:f32)->vec3f {
    var sum = vec3f(0.);
    for(var i=0;i<24;i++){
        let z = f32(i)/24.;
        let u = p.x*(1.+z*.6) + phase + .18*p.y + t*.008;
        let bow = .31 + .109*sin(u*4.9+z*1.9)+.035*sin(13.*u+t*.21+z*2.)+
            .029*noise(vec2f(u*13.,z*3.))+z*.10;
        let y = p.y-bow;
        let rib = noise(vec2f(u*95.+z*12.,t*.24+phase));
        let beams = (.24+.76*rib)*(.2+.8*noise(vec2f(u*24.,t*.17)));
        let shape = smoothstep(-.008,.012,y)*exp(-max(y,0.)*(11.+7.*rib));
        let hue = mix(vec3f(.095,.76,.62),vec3f(.42,.18,.66),smoothstep(.01,.125,y));
        sum += hue*beams*shape;
    }
    return sum*.092;
}
fn cloud_field(q:vec2f) -> f32 {
    let warp = fbm(q*.68);
    return fbm(q+warp*.91)*.85+.15*warp;
}
// Orthographic slice through the wind-sheared bank. Backlit optical
// thickness controls transmission and a wider lobe approximates multiple scatter.
fn density3(q:vec3f) -> f32 {
    let cell = floor(q.z);
    let f = fract(q.z);
    let b = q.xy+cell*vec2f(17.1,32.8);
    return mix(noise(b),noise(b+vec2f(17.1,32.8)),f*f*(3.-2.*f));
}
fn cloud_volume(q:vec3f) -> f32 {
    let field = .54*density3(q)+.27*density3(q*2.13+13.7)+.13*density3(q*4.41+32.)+.06*density3(q*9.2);
    return smoothstep(.448,.71,field);
}
fn light_transport(p:vec2f, solar:vec2f, t:f32, thickness:f32) -> vec3f {
    let toward = solar-p;
    let r = length(toward);
    let ray = normalize(vec3f(toward*2.4,.45));
    let point = vec3f(p*vec2f(9.,15.)-vec2f(.035*t,0.),.52);
    let extinction = max(0.,thickness+.025)*16.;
    var tau = 0.;
    var scattered = vec3f(0.);
    for (var i=0;i<9;i++) {
        let d = (f32(i)+.5)/9.;
        let q = point+vec3f(0.,0.,d*1.8);
        let water = extinction*(.32+.97*cloud_volume(q));
        let absorb = 1.-exp(-water*.24);
        var shade = 0.;
        for(var k=1;k<=5;k++){
            let step = f32(k)*.23;
            shade += cloud_volume(q+ray*step)*.53;
        }
        let optical = (1.-d)*extinction*(.56+shade);
        let direct = exp(-optical);
        // Approximate lateral diffusion within the cloud. Neighbouring light
        // paths can feed the shadowed side, with a warmer, wider red lobe.
        let across = normalize(vec3f(ray.z,0.,-ray.x));
        let spread = across*(.12+.28*d);
        let sides = cloud_volume(q+spread+ray*.5)+cloud_volume(q-spread+ray*.5);
        let side_depth = (1.-d)*extinction*(.56+1.325*sides);
        let diffuse = exp(-side_depth*vec3f(.13,.21,.32));
        let multiple = .40*exp(-optical*.31)+.20*diffuse;
        scattered += exp(-tau)*absorb*(direct*vec3f(1.,.62,.30)+multiple*vec3f(1.,.38,.21));
        tau += water*.24;
    }
    let phase = .23+.77*pow(1.+r*r*18.,-1.5);
    return scattered*phase;
}
// Trace from the eye through illuminated haze. The projected cloud plane
// occludes the sun at a different point along each view ray.
fn shafts(p:vec2f,s:vec2f,t:f32)->f32 {
    let d = p-s;
    var light = 0.;
    for(var i=0;i<40;i++){
        let z = (f32(i)+.5)/40.;
        let x = s+d*(.21+.78*z);
        let q = (x-vec2f(t*.0016,0.))*vec2f(31.,18.)+vec2f(18.1,7.53);
        let water = .61*noise(q)+.26*noise(2.19*q)+.13*noise(q*5.23);
        let visibility = exp(-max(0.,water-.39)*19.);
        light += visibility*exp(-z*1.36);
    }
    let cone = smoothstep(.004,.092,d.y)*(1.-smoothstep(.07,.37,d.y));
    return light/40.*cone*exp(-length(d)*3.9);
}
fn heavens(p:vec2f,t:f32,sun:f32) -> vec3f {
    let x = p.x;
    let y = p.y;
    let r = length(p-vec2f(0,sun));
    let dusk = smoothstep(.3,6.7,t);
    let center = exp(-abs(x)*2.85);
    var sky = mix(vec3f(.16,.21,.36),vec3f(.017,.031,.093),smoothstep(.0,.46,y));
    sky += vec3f(.06,.04,.11)*(fbm(p*4.+8.)-.4);
    sky += stars(p,t)*smoothstep(.08,.36,y);
    sky += curtain(p,t,0.) + curtain(p*vec2f(-1.,1.05)+vec2f(.22,-.09),t,1.5)*.56;
    let glow = mix(vec3f(.51,.19,.19),vec3f(.85,.38,.17),dusk);
    sky += glow*(.09+.86*center)*exp(-y*13.);
    sky += vec3f(.15,.055,.10)*exp(-y*5.8);
    sky += vec3f(.23,.12,.061)*exp(-r*12.)*dusk;
    let disk = 1.-smoothstep(.0346,.0353,r);
    sky = mix(sky,vec3f(.994,.70,.405)+vec3f(0.,.16,.20)*smoothstep(.0,.09,y),disk);
    // Sloping, wind-sheared cumulus banks, rim-lit from below.
    for(var i=0;i<3;i++){
        let j = f32(i);
        let q = vec2f(x*.79-t*.0025,y*1.9+abs(x)*.03)* (4.8+j*3.7)+vec2f(32.7+j*11.4,7.+j*14.1);
        let height = .026+.21*pow(abs(x),1.5);
        let band = smoothstep(.004,.027,y)*(1.-smoothstep(height*.52,height+.04+j*.018,y));
        let side = smoothstep(.12,.54,abs(x));
        let field = cloud_field(q);
        let density = field-.605+.246*band-.16*exp(-abs(x)*13.)+.049*side-.13*(1.-side)*(1.-band);
        let a = smoothstep(-.024,.038,density)*smoothstep(.001,.019,y);
        let edge = exp(-max(0.,density)*26.);
        let lit = clamp((field-cloud_field(q+vec2f(-sign(x)*.056,-.068)))*5.5,0.,1.);
        let tint = mix(vec3f(.39,.24,.36),vec3f(.98,.52,.26),center);
        let shadow = vec3f(.052,.07,.145)+vec3f(.15,.12,.19)*(1.-field)*(.9-.25*j);
        let clouds = shadow + tint*(.33*edge+.58*lit)*exp(-y*5.3)*(.52+.48*dusk);
        let rim = vec3f(.62,.22,.075)*exp(-r*5.)*(edge*.86+lit*.75+.11);
        var cloud_light = clouds+rim;
        if a > .001 {
            let volume = light_transport(p,vec2f(0.,sun),t,density);
            cloud_light += volume*(.34+.52*dusk)*exp(-2.7*y)/(1.+.55*j);
        }
        sky = mix(sky,cloud_light,a*.96);
    }
    sky += shafts(p,vec2f(0.,sun),t)*vec3f(1.,.60,.37)*(.46+1.85*dusk);
    sky += glow*.36*exp(-y*60.)*center;
    sky += vec3f(.21,.13,.057)*exp(-r*13.)*dusk;
    sky += vec3f(.12,.075,.04)*exp(-abs(r-.035)*60.)*dusk;
    return sky;
}
fn elevation(t:f32) -> f32 {
    let remaining = 1.-clamp(t/6.95,0.,1.);
    return mix(-.038,.060,1.-remaining*remaining);
}
fn scenery(p:vec2f,t:f32) -> vec3f {
    let sun = elevation(t);
    let depth = max(-p.y,0.);
    let w = vec2f(p.x*18.,log(.013+depth)*112.+t*.39);
    let n = noise(w)+.47*noise(w*2.3)-.735;
    let ripple = n*(.002+depth*.045)*smoothstep(0.,.026,depth);
    let reflected = vec2f(p.x+ripple*.24,abs(p.y)+ripple);
    var c = sample_sky(reflected,t,sun);
    if p.y < 0. {
        let grazing = clamp(depth/sqrt(1.+dot(p,p)),0.,1.);
        let fresnel = .0204+.9796*pow(1.-grazing,5.);
        c *= vec3f(.83,.88,.96)*(.45+.50*fresnel);
        c += vec3f(.035,.06,.085)*depth;
        let glitter = smoothstep(.2,.57,n)*exp(-abs(p.x)*16./(.31+depth*3.))*exp(-depth*5.);
        c += vec3f(.48,.25,.092)*glitter*smoothstep(1.,4.,t);
    }
    c += vec3f(.11,.067,.04)*exp(-abs(p.y)*1350.);
    return c;
}
