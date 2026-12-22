# Projected decals

`engine.decals` paints oriented-box decals onto the opaque scene. Each decal is
a box in world space; every visible surface point inside the box, reconstructed
from the scene depth, receives the decal's colour response, and optionally its
normal and roughness. Decals follow the
surface they land on (floors, walls, curved meshes) without changing geometry.

The passes are native features of `engine-render-pipeline`
([rendering-architecture.md](rendering-architecture.md)); the authored path is
`Camera3D.decals` ([project-format.md](project-format.md)).

## Model

For every decal and every pixel in the decal's screen rectangle:

1. Read scene depth. Sky and cleared depth (1.0) are skipped.
2. Reconstruct the world position with the inverse of the jittered
   view-projection (the transform the opaque pass rasterised with).
3. Transform into the decal's box space, where the volume is the cube
   `[-1, 1]^3`; pixels outside it are skipped, so a surface in front of or
   behind the box is never decorated (**depth respect**).
4. Edge fade: `smoothstep(0, edge_fade, 1 - max(|x|, |y|, |z|))`, the distance
   to the nearest face as a fraction of the half extent. `edge_fade = 0` is a
   hard edge.
5. Angle fade: the surface normal (the world normals prepass) against the
   decal's projection axis. The decal faces its local **+Z** and projects
   toward -Z, so a surface receives it when `dot(normal, axis) > 0`. Between
   `max_angle - angle_fade` and `max_angle` the weight falls smoothly to zero;
   surfaces at or beyond `max_angle`, edge-on surfaces and surfaces facing away
   get nothing. A pixel without a normal (coverage 0) skips the angle fade.
6. Optional texture, sampled over the local XY face (u along +X, v along -Y,
   bilinear, clamped): RGB multiplies the albedo, alpha multiplies coverage.
7. Response (below): colour written over the previous scene colour, normal and
   roughness into the decal material.

Decals apply in list order, each reading the result of the previous one, so a
later decal draws on top of an earlier one.

### Colour response

`engine.decals` runs after lighting. The pipeline is forward-lit without a
G-buffer, so this pass is a **lit-colour modulation** applied to the already-lit
HDR scene colour:

| Response | Field | Effect |
| --- | --- | --- |
| Albedo, multiply | `blend: multiply` (default), `albedo`, `opacity` | `lit * lerp(1, albedo, opacity * coverage)`: stains, grime, tint. Cannot brighten and cannot paint onto black. |
| Albedo, paint | `blend: paint` | `lerp(lit, albedo * luma(lit), opacity * coverage)`: replaces the hue and keeps the lit brightness. Exact for a white diffuse surface; other surfaces are an approximation, because the original albedo is unknown. |
| Emissive | `emissive` | `+ emissive * coverage`. Not scaled by `opacity`, so `opacity: 0` is an emissive-only decal. |

Specular highlights of the surface are tinted with the diffuse light, because
the lit colour no longer separates them. The colour does not receive its own
shadows; it inherits whatever lighting the surface had.

### Normal and roughness response

`engine.decals.material` runs **before** lighting, so highlights, shadow edges and
reflections follow the decal ([decision](decisions/decal-material-response.md)):

| Response | Field | Effect |
| --- | --- | --- |
| Normal | `normal_opacity`, `normal_texture` | `normalize(lerp(surface normal, decal normal, normal_opacity * coverage))`, where the surface normal includes its own normal map |
| Roughness | `roughness`, `roughness_opacity` | `lerp(surface roughness, roughness, roughness_opacity * coverage)` |

- Coverage is the texture alpha times both fades, as for `emissive`. `opacity` does
  not scale these responses, so `opacity: 0` with a low `roughness` is a wet patch
  without colour.
- **Decal normal.** Without `normal_texture` it is the geometric normal of the
  surface, so the decal flattens the normal map below it. A normal map uses the
  linear view of the texture and the convention of the mesh normal map: red along +u
  (local +X), green along +v (local -Y), blue along the geometric normal. It is laid
  on the surface, not on the box, so it follows curved receivers.
- Later decals cover earlier ones by their weight.
- Both opacities are 0 by default. The defaults, and every decal written before these
  fields existed, have no such response.

Who responds: the built-in lit material and material graphs, on opaque meshes. Unlit
materials have no lighting to change. A custom mesh shader can call
`engine_decal_surface(surface, input.position.xy)` before it lights an opaque
surface. Metalness has no decal response.

The pass blends the decals into a render-size texture with two `Rgba16Float` layers:

| Layer | rgb | a |
| --- | --- | --- |
| 0 | decal normal (world) times its weight | weight left for the surface normal |
| 1 | r: decal roughness times its weight | weight left for the surface roughness |

The material reads it at group 0, binding 15 and computes `surface * a + rgb`. Where
`a` is 1 it does not touch the surface.

## Placement

`engine.decals.material` runs in the `Opaque` stage, `.before("engine.opaque")`. It reads
the depth and the normals of the prepass and must be complete before the meshes are lit.
Its target is allocated while the feature runs in the view and freed after; otherwise the
material reads a 1x1 placeholder. Disabling `engine.prepass.normals` in a view removes the
depth it needs, and with it the response.

`engine.decals` runs in the `OpaqueEffects` stage (after Opaque and Sky, before
Transparent), registered disabled by default. It needs the normals prepass
(`FeatureNeeds::normals`), which the pipeline then runs. Consequences:

- Only opaque built-in meshes are decorated. Transparent geometry is drawn
  after the pass and is neither decorated nor does it hide or shift decals.
- `engine.decals` is ordered `.before("engine.ssr")`: SSR reflects decorated
  surfaces, and `engine.atmosphere.aerial` (`.after("engine.ssr")`) tints them,
  and `engine.fog` (after both, [rendering-fog.md](rendering-fog.md)) fogs them,
  so the `OpaqueEffects` order is decals, SSR, aerial perspective, fog. Later stages
  (upscaling, post-processing) see the decorated colour.
- The pass reads `ScenePipeline` depth at render size, so it works with every
  upscale route (the decorated colour is the scene colour).

A non-empty `ViewData::decals` turns the feature on unless the view disables it
(`FeatureOverrides` entry `engine.decals = false`); an empty list leaves it
off, so existing images are unchanged. A decal with a normal or roughness response
also turns `engine.decals.material` on. `engine.decals = false` switches that response
off too, whatever the view says about `engine.decals.material`;
`engine.decals.material = false` alone keeps the colour.

### Other readers of normals and roughness

- **Screen-space reflections.** `engine.surface_material` runs the same shader code, so
  its normal, roughness and fallback specular include the decals
  ([rendering-ssr.md](rendering-ssr.md)).
- **Ambient occlusion and ray tracing** read the normals prepass, which stays geometric:
  decal normals do not change them, and neither do normal maps. The lit material compares
  the decorated roughness with the cutoff of the traced reflections.
- **Blended meshes** are skipped, because the texel belongs to the opaque surface behind
  them. They keep their own fog and aerial perspective ([rendering-fog.md](rendering-fog.md)).
- **Motion vectors** and temporal passes are unaffected; the response has no history.

### Cost

One full-image copy to the stage destination, then per decal one scissored draw
over the decal's screen rectangle plus a copy of that rectangle back to the
source. Decals whose volume is entirely off screen or behind the camera, and
decals without a colour response (opacity 0 and emissive 0), are not drawn. A box that
straddles the camera plane covers the whole target.

`engine.decals.material` is one render pass over two layers with one scissored, blended
draw per decal that has such a response, and no copies. The lit material does two texel
loads per opaque fragment, with or without decals. Neither cost has been measured.

## Native API

```rust
let mut view = ViewData::new(...)?;
view.decals = vec![Decal {
    center: Vec3::new(0.0, 0.0, 0.0),
    rotation: Quat::from_rotation_arc(Vec3::Z, Vec3::Y), // faces +Y
    half_extents: Vec3::splat(1.0),
    albedo: Vec3::new(1.0, 0.1, 0.1),
    ..Default::default()
}];
```

`Decal::validate` is a pure function; the pass validates every decal each frame
and a failure stops the frame naming the decal index (`decal 1: decal opacity
must be finite in 0..=1`). `ScenePipeline::decal_report(view)` returns the last
`DecalReport` (`submitted`, `drawn`, `culled`, `dropped_overflow`,
`missing_textures`); it is absent while the view has no running decal pass.

| Field | Range / default |
| --- | --- |
| `center` | finite, within 100000 of the origin |
| `rotation` | finite nonzero quaternion (normalised on use) |
| `half_extents` | each in `(0, 100000]`, default 0.5 |
| `albedo` | each channel `0..=1`, default white |
| `opacity` | `0..=1`, default 1 |
| `emissive` | each channel `0..=1000`, default 0 |
| `max_angle` | `(0, pi/2]` radians, default 70 degrees |
| `angle_fade` | `0..=max_angle` radians, default 15 degrees |
| `edge_fade` | `0..=1`, default 0.1 |
| `texture` | `None`, `Texture(Arc<GpuTexture>)` or `Missing` |

### Limits and overflow

- A view **draws at most 64 decals** (`MAX_DECALS`). Valid decals past the 64th
  in list order are dropped and counted in `DecalReport::dropped_overflow`;
  the frame still renders.
- A view **accepts at most 1024 submitted decals** (`MAX_SUBMITTED_DECALS`).
  A longer list is invalid input: `ViewData::validate` rejects it (and any
  invalid decal, naming its index) when the frame starts, before any stage is
  encoded, so the view's histories are untouched.
- Authored cameras are stricter: `Camera3D.decals` accepts at most 64 entries,
  and validation rejects more (`camera3d.decals.too_many`), so the dropped path
  only occurs for native callers.

### Missing textures

`DecalTexture::Missing` stands for a texture that was requested but could not
be resolved. The decal renders flat (albedo and opacity only), is counted in
`DecalReport::missing_textures`, and is never an error. The authored path does
not carry textures yet, so authored decals are flat. A missing normal map leaves the
geometric normal and counts the same way.

## Authored settings

`Camera3D.decals` (default empty; absent or `[]` = off, byte-identical output)
is a list of up to 64 entries:

| Key | Default | Meaning |
| --- | --- | --- |
| `position` | `[0,0,0]` | world position of the box centre |
| `rotation` | `[0,0,0,1]` | orientation quaternion `[x,y,z,w]` |
| `half_extents` | `[0.5,0.5,0.5]` | half size along local X, Y, Z |
| `albedo` | `[1,1,1]` | linear albedo |
| `opacity` | `1` | opacity of the albedo response |
| `blend` | `"multiply"` | `"multiply"` or `"paint"` |
| `emissive` | `[0,0,0]` | added radiance (HDR scene units) |
| `normal_opacity` | `0` | how far the decal flattens the surface's normal map |
| `roughness` | `0.5` | perceptual roughness of the decal |
| `roughness_opacity` | `0` | how far it replaces the roughness of the surface |
| `max_angle` | `1.2217` | radians; surface-normal cut-off |
| `angle_fade` | `0.2618` | radians of fade below `max_angle` |
| `edge_fade` | `0.1` | fraction of the half extent faded at each face |

Unknown keys and out-of-range or non-finite values are rejected when the
project loads (`camera3d.decals.invalid`). The normal and roughness keys are left out
of saved files while they hold their defaults. A non-empty list enables
`engine.decals`; `render_features["engine.decals"] = false` wins. The desktop
host translates positions by the applied floating origin and validates again
before submission; the camera's list replaces the previous one every frame, so
removing the decals restores the undecorated image exactly.

Authored decals live on the camera, not on entities, so moving or animating a
decal means rewriting the camera's list.

## Validation

Pure CPU tests (`cargo test -p engine-render-pipeline decals`, `-p engine-project
--test rendering -- render_decals::`, `-p engine-desktop decals`) cover input validation,
overflow, culling, ordering, uniform packing and the authored schema.

Ignored GPU readback tests, run with `--ignored --test-threads=1` on a real
adapter:

- `crates/engine-render-pipeline/tests/gpu_decals.rs`: pixels change inside the
  projected volume and stay bit-identical outside; a box that does not reach the
  surface and a nearer surface outside the box leave pixels unchanged;
  angle-fade (facing, edge-on, facing away, 45 degree tilt against 30 and 60
  degree cut-offs, soft cut-off); edge fade; opacity, paint and emissive
  response; list order; texture alpha, `Missing` textures and the report;
  overflow keeping the first 64; an invalid decal failing the frame; resize,
  removal restoring the baseline and an explicit disable. For the normal and
  roughness response: the lit floor under a decal equals a floor whose material has
  that roughness, that normal map or no normal map, and is bit-identical outside;
  half opacity and list order; no pass and no change without a response; the
  switches; blended meshes and the normals prepass untouched; the surface-material
  targets; and the same under image-based lighting, whose layout binds the most
  textures.
- `crates/engine-desktop/tests/gpu_authored_decals.rs`: project JSON to pixels,
  removal, the `render_features` switch, resize and a rejected invalid decal.

These tests were written without being run in the sessions that added them;
GPU results are not yet recorded.

## Limits

- Albedo is a lit-colour modulation, without re-lighting
  ([Colour response](#colour-response)). There is no metallic response.
- Normal and roughness reach only shaders that call `engine_decal_surface`: not
  terrain, foliage, water or other custom shaders. Those still get the colour.
- The response follows the depth and normals of the prepass, so a surface that the
  prepass does not draw where it is seen is decorated wrongly or not at all.
- Opaque geometry in the scene depth only. Angle fade uses the engine normals
  prepass, which draws opaque built-in-path meshes with engine transforms
  (custom vertex displacement is not applied there), so a mesh with a custom
  shader is decorated by its depth but fades by the undisplaced normal.
- Authored decals are flat (no colour texture or normal map) and camera-attached.
- Each decal costs a rectangle copy; 64 large overlapping decals at high
  resolution are expensive. No performance numbers have been measured.
- The reconstruction uses the jittered inverse view-projection the opaque pass
  rasterised with, so it is consistent under temporal jitter; there is no
  decal history.
