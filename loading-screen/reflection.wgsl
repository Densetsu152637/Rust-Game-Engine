@group(1) @binding(0) var sky_image: texture_2d<f32>;
fn read_sky(pixel:vec2i)->vec3f {
    let last = vec2i(textureDimensions(sky_image))-1;
    return textureLoad(sky_image,clamp(pixel,vec2i(0),last),0).rgb*2.;
}
fn sample_sky(p:vec2f,t:f32,sun:f32)->vec3f {
    let size = camera.view_projection[0].yz;
    let xy = vec2f(p.x*size.y+.5*size.x+camera.view_projection[0].w,
                   (.535-p.y)*size.y)-.5;
    let i = vec2i(floor(xy));
    let f = fract(xy);
    return mix(mix(read_sky(i),read_sky(i+vec2i(1,0)),f.x),
               mix(read_sky(i+vec2i(0,1)),read_sky(i+vec2i(1)),f.x),f.y);
}
