# Farwake Engine intro

The optional title sequence starts on black, opens on a still ocean, holds the title through the ninth second and fades to black by ten seconds. The renderer submits 300 or 1200 independent frames to the engine's offscreen RenderDevice. It reads back native RGBA8 at 30 or 120 frames per second of animation. No upscaling, interpolation, audio or external artwork is involved.

## Include it in a game

Run once from the engine checkout, with a trusted FFmpeg installation and a graphics adapter. The default export is a silent 1920 × 1080, 30 fps H.264 movie. The NVIDIA option uses NVENC. The portable path uses libx264.

```sh
python scripts/farwake.py /path/to/game
python scripts/farwake.py /path/to/game --size 3840x2160 --fps 120 --nvenc --replace
python scripts/farwake.py /path/to/game --scene mountain --size 3440x1440 --replace
```

The output is `branding/farwake.mp4` under the game directory containing `project.json`. Normal project packaging copies that directory into each export. No render or encoder runs during packaging. An unbranded project incurs no video payload. Remove the file and any references to opt out. Do not put a private build input or custom shader in the project tree unless it should also ship.

Playback is a game choice. Add this entry to the project's assets array and follow [video playback](video.md) to configure trusted decoder tools and a startup scene.

```json
{"id":"asset:farwake","kind":"video","path":"branding/farwake.mp4"}
```

Use `{"asset":"asset:farwake","stream":"intro","autoplay":true}` for the engine.VideoPlayer data. Draw `stream:intro` on a centered sprite with the movie's width-to-height ratio. Keep the aspect ratio when fitting to other displays. Use a black background, allow skipping and proceed when loading completes or playback fails. Adding the file alone does not start a decoder. A 120 Hz display and sufficient decoding and upload capacity are needed for full cadence. A host can drop late video frames.

## Art direction

The built-in scenes are `ocean` and `mountain`. Pass a trusted WGSL file to `--scene` for a custom game. Define `fn scenery(p: vec2f, t: f32) -> vec3f` returning display RGB in 0–1. Time is in seconds. Coordinates are in screen heights with positive Y up and the horizon at 53.5% from the top. Wider frames reveal more scenery at the sides. Keep the center clear for the lettering. See [the mountain example](../crates/engine-render-wgpu/examples/farwake/mountain.wgsl) and [shared helpers](../crates/engine-render-wgpu/examples/farwake/common.wgsl). The title pass owns the wordmark, fade and conversion to the sRGB target.

Use `--size 2560x1080` or `--size 3440x1440` for exact ultrawide variants. The exporter enforces the engine video limits. For a still, run the example with arguments `930 1 ocean 3840 2160` and pipe stdout as one raw RGBA frame. The first two arguments are the starting frame and frame count.

## Startup budget

Keep the scene source in the game production pipeline. Distribute one movie rendition or a still for each build. A 4K RGBA8 frame is about 31.6 MiB. At 120 fps this is about 3.7 GiB/s before additional copies. A 1080p30 frame is about 7.9 MiB and the same calculation gives about 237 MiB/s. A small compressed file does not guarantee smooth playback. Use a still for hosts missing the decoder or with tight memory and startup budgets.

To check whether live rendering is viable, run the following with the same adapter and scene as the game.

```sh
cargo run --locked -p engine-render-wgpu --example farwake -- 660 181 ocean 3840 2160 measure
```

The first frame warms up and synchronizes. The reported time covers the next 180 offscreen submissions and a single final readback. It excludes initial pipeline creation, presentation, encoding and game loading. It measures elapsed time, not GPU timestamps. A 120 Hz refresh interval is 8.33 ms.
