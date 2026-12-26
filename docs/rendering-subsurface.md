# Subsurface scattering on built-in mesh materials

To spread direct light under a dielectric surface, add `subsurface` to
`MeshMaterial`. Start with distances close to the depth light travels in the
material. A longer red distance softens the red edge of a shadow more than
its green or blue edge. For example, this profile uses centimetre-scale wax.

```json
{
  "subsurface": {
    "distance": [0.01, 0.004, 0.002],
    "strength": 0.7,
    "quality": "high",
    "tint": [1.0, 0.9, 0.8],
    "thickness": 0.001
  }
}
```

Omit the profile or set it to null for ordinary lighting. All numbers must be
finite and in 0..1. Within a profile these defaults apply.

| Field | Default | Effect |
| --- | --- | --- |
| `distance` | [0.003, 0.001, 0.0005] | RGB Gaussian widths in metres. Zero keeps a channel local. |
| `strength` | 0.5 | Fraction of diffuse irradiance redistributed. Zero disables scattering. |
| `tint` | [1, 1, 1] | RGB fraction of scattered light retained. |
| `quality` | "low" | Choose "low" for four neighboring samples or "high" for twelve. |
| `thickness` | null | Optional slab thickness in metres. Null disables transmission. |
| `thickness_from_red` | false | Multiply thickness by linear red from `metallic_roughness_texture`. Requires both the texture and a numeric thickness. |

For thin leaves, set the thickness to the maximum leaf thickness, enable
`thickness_from_red`, and pack thinner areas darker. This uses the existing
texture sample. Green and blue still control roughness and metalness.
Backlighting takes a fraction exp(−thickness / distance) of each scattered
channel, leaving the remaining fraction for reflected diffuse light. Shadow
casters, including the leaf itself, can block the backlight.

## Cost and limits

Both tiers run in the existing mesh shader on the baseline mesh device.
There are no extra passes, full-screen targets or texture bindings.
The mesh material binding grows by 48 bytes per unique material before
dynamic uniform alignment. Use low on limited GPUs or omit the profile.
For each active fragment and each light in its cluster, low adds four
irradiance evaluations and high adds twelve. Transmission can add one more.
Each lit sample can invoke the existing shadow filter. Limit the screen
area of scattering meshes and the number of overlapping shadowed lights.

The shader samples direct light on the tangent plane at the shaded point,
using the local surface normal, material and light list. It normalizes the
Gaussian weights per channel. Low uses a cross at one maximum RGB distance.
High adds diagonal and double-distance taps. Both can miss narrow light
features or undersample a channel much shorter than the longest one.
The plane extends past the mesh boundary and cannot follow folds or resolve
the actual back surface. Shadow maps and clouds vary across the footprint.
Screen contact and traced masks stay at the receiver. No neighboring object's
color enters the filter. GGX, indirect light, sprites, custom shaders, unlit
surfaces and fully metallic pixels keep their ordinary shading.

Existing serialized scenes need no migration. Rust callers spelling out
every field of `MeshMaterial` or `MaterialParams` should add
`subsurface: None` or use `..Default::default()`. Custom WGSL that constructs
a mesh `EngineMaterial` by position must include the three appended vec4s.
