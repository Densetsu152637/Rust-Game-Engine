# Decal material response decision

Decision record of roadmap node `fx-decals-material-response`. It settles how a projected
decal changes the normal and the roughness of the surface below it in a renderer that has no
G-buffer. [Projected decals](../rendering-decals.md) describes the result.

## Problem

`engine.decals` runs after lighting and modulates the lit colour. A changed normal or
roughness has to reach the lighting itself, so it must be known before the opaque pass lights
the surface.

Constraints:

- The native indirect material used 15 sampled textures and wgpu's default limit is 16.
  Raising a requested device limit needs a stated reason.
- Screen-space reflections read the shaded normal and roughness from the surface-material
  targets, which a variant of `lit.wgsl` writes. They must see the decal too.
- Blended meshes use the same shader as opaque ones. A decal on the floor must not show on
  the glass in front of it.
- Scenes without decals, and decals without such a response, keep their image and gain no pass.

## Decision

A **thin normal/roughness pre-pass target**, applied by the lit material.

1. `engine.decals.material` runs in the Opaque stage before `engine.opaque`. The normals
   prepass has written depth and geometric normals by then, so the pass projects decals
   exactly like `engine.decals` does.
2. It blends them, in list order, into a render-size texture with two `Rgba16Float` layers.
   Layer 0 holds the weighted decal normal, layer 1 the weighted roughness; the alpha of each
   is the weight left for the surface.
3. `lit.wgsl` calls `engine_decal_surface` after its own normal and roughness maps and before
   lighting. The surface-material variant shares that code, so reflections agree with the
   shaded image. Blended meshes skip the call.
4. Two layers of one array texture cost **one** binding (group 0, binding 15). The native
   indirect material now uses all 16 sampled textures of the default limit, and no requested
   limit changes. The uniform and sampler counts are the same as before.
5. Without a response the feature is off, the target is not allocated and binding 15 holds a
   1x1 placeholder whose weights leave the surface untouched, bit for bit.

The material costs two texel loads per opaque fragment, also without decals. The cost is not
measured.

## Alternatives

| Option | Why not |
| --- | --- |
| Decals applied in forward shading: a decal list and their textures bound to the material | One binding for the list is a buffer, but every decal can have its own colour and normal texture. With one binding left they need an atlas or an array of equal sizes, or binding arrays, which are an optional device feature. Every lit fragment would also loop over the decals, or a second cluster grid would be needed |
| A full G-buffer | Replaces the forward renderer; far more than decals need |
| Decal normals written into the normals prepass | Ambient occlusion and ray tracing read it as geometry, and it cannot tell a decal from a normal map: the lit material would lose its own map everywhere |
| One `Rgba16Float` layer with an octahedral normal | Fixed-function blending of overlapping decals does not work on octahedral coordinates, and there is no channel for the second weight |
| Two separate 2D targets | Two bindings, 17 sampled textures |
| Re-lighting in `engine.decals` | The pass would repeat the light loop and all indirect terms, without the albedo and metalness of the surface |

## Consequences

- **The default sampled-texture limit is full.** The next texture of the lit material has to
  replace or share one, or the engine has to request a higher limit.
- Only shaders that call `engine_decal_surface` respond: the built-in lit material and
  material graphs, which are built from it. Other custom shaders can call it. Terrain, foliage
  and water do not yet.
- The normals target stays geometric. Ambient occlusion and ray-traced effects therefore
  ignore decal normals, as they ignore normal maps; the lit material still picks reflections
  by the decorated roughness.
- Motion vectors and the render thread are not affected: the decals and their textures travel
  in `ViewData` as before, and the pass has no history. There is no MSAA to resolve.
