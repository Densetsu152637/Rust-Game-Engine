# Camera weather

Add `weather` to the active `Camera3D` in a project scene. The
[weather lookout](../crates/engine-desktop/examples/weather/scene.json)
contains one camera and uses no external assets. From the repository root,
run `cargo run -p engine-desktop --example weather` to watch clouds turn
into a thunderstorm. The window uses the system audio output and includes
a brief light pulse. For a quiet scene without flashes, run
`cargo run -p engine-desktop --example weather -- snow`.
The optional argument selects an immediate preset with default controls.

| Preset | What to expect |
| --- | --- |
| `clear` | Daylight sky without weather clouds or fog |
| `cloudy` | Partial cover |
| `overcast` | Thick cover and dimmer daylight |
| `fog` | Dense haze extending well above ground |
| `ground_mist` | Exponential mist concentrated near the ground |
| `rain` | Wind-driven streaks under heavy cloud |
| `thunderstorm` | Stronger rain, dark sky, light pulses and delayed thunder |
| `snow` | Slow white flakes |
| `hail` | Fast, short, icy pellets |
| `sandstorm` | Amber dust, moving haze and airborne grit |

Omit `weather` or set it to null to keep the original scene. An empty object
selects clear daylight. Rust callers with exhaustive `Camera3D` literals
should add `weather: None`. The following object goes inside `Camera3D`.

```json
{
  "weather": {
    "preset": "thunderstorm",
    "from": "cloudy",
    "transition_seconds": 6,
    "wind": [3, 1],
    "particles": 2048,
    "lightning": 0.25,
    "thunder": 0.6,
    "strike_distance": 686
  }
}
```

## Transition and sound

Set `from` for a timed transition to `preset`. Both `start_seconds` and
`transition_seconds` default to zero and accept 0 through 86400 seconds.
They use elapsed runtime time, including time in earlier scenes. Before
the start the source holds. A zero duration cuts immediately at the start.
Otherwise the engine eases cloud cover, light and haze, and divides one
particle budget between the two presets. Without `from`, the target applies
immediately.

Storm strikes follow the runtime clock at 1 second, then every 8 seconds.
Only a strike observed by the active camera during a simulation tick can
start a flash. Scene changes clear the outgoing flash and pending thunder.
Storm weight at the strike drives both a 0.32 second sunlight and ambient
pulse and its thunder. Set `lightning` to zero to remove flashes or reduce
it below the default 0.5. Set `thunder` to zero to mute sound independently
(default 0.6). Both accept 0 through 1. Sound arrives on the first simulation
tick at or after the strike plus `strike_distance` divided by 343 m/s.
Distance accepts 10 through 2000 metres (default 343). The example uses a
two-second delay. The project mixer plays one generated, two-second mono
clip on the effects bus. A host embedding the runtime supplies its mixer
with `Runtime::set_audio`. Rendering a still frame alone produces no sound.

## Cost and limits

| `quality` | Cloud downscale per axis | Primary / light steps | Dust noise steps |
| --- | --- | --- | --- |
| `low` (default) | 4 | 12 / 2 | 4 |
| `high` | 2 | 32 / 4 | 12 |

Start with low and reduce `particles` (default 1024, range 0 through 8192)
for limited GPUs. Zero skips the local particle draw. Each frame builds
at most one transparent mesh with four vertices and two triangles per
candidate, before rejecting particles outside the depth range. Reserve
the mesh ID `engine.weather.particles`. The field repeats over 14 metres.
Wind uses horizontal `[x,z]` metres per second, default `[2,0.5]`, up to
100 in either direction. `seed` (unsigned 32-bit integer, default 1)
selects cloud noise and particle positions. `ground_height` sets the fog
base in world metres, default 0 and range −1000000 through 1000000.

Weather supplies a default atmosphere if needed, replaces camera fog and
cloud layers during runtime extraction, and scales the first directional
light or supplies a sun if absent. Explicit render feature overrides still
apply. The separate `clouds.weather` field only configures cloud variation
on manually authored cloud layers. Native hosts passing a hand-built
render frame should use runtime extraction for preset resolution.

Set `sheltered` to true under cover. This hides local particles while
keeping distant haze, sky and sound. The flag defaults to false. The engine
does not infer shelter from roofs, simulate impact collisions or accumulate
snow. Lightning changes illumination without drawing a bolt.
