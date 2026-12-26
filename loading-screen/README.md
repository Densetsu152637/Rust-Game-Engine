# Farwake Engine intro

The optional ten-second title sequence starts on black and opens on a still ocean. The sun rises fastest at the start and settles at 6.95 seconds. The background fades to black by 8 seconds. The wordmark stays illuminated alone for one second and fades to black over the last second. The renderer submits 300 or 1200 independent frames to the engine's offscreen RenderDevice. It reads back native RGBA8 at 30 or 120 frames per second of animation. No upscaling, interpolation, audio or external artwork is involved.

All three cloud banks trace sunlight through a density field. Two lateral samples per step approximate light diffusing from nearby illuminated water droplets, with wider red transmission. This is a volume approximation. The surface material scattering model assumes a solid boundary and does not apply here.

## Include it in a game

Run once from the engine checkout, with a trusted FFmpeg installation and a graphics adapter. The default export is a silent 1920 × 1080, 30 fps H.264 movie. The NVIDIA option uses NVENC. The portable path uses libx264.

```sh
python loading-screen/farwake.py /path/to/game
python loading-screen/farwake.py /path/to/game --size 3840x2160 --fps 120 --nvenc --replace
python loading-screen/farwake.py /path/to/game --scene mountain --size 3440x1440 --replace
```

The output is `branding/farwake.mp4` under the game directory containing `project.json`. Normal project packaging copies that directory into each export. No render or encoder runs during packaging. An unbranded project incurs no video payload. Remove the file and any references to opt out. Do not put a private build input or custom shader in the project tree unless it should also ship.

Playback is a game choice. Add this entry to the project's assets array and follow [video playback](../docs/video.md) to configure trusted decoder tools and a startup scene.

```json
{"id":"asset:farwake","kind":"video","path":"branding/farwake.mp4"}
```

Use `{"asset":"asset:farwake","stream":"intro","autoplay":true}` for the engine.VideoPlayer data. Draw `stream:intro` on a centered sprite with the movie's width-to-height ratio. Keep the aspect ratio when fitting to other displays. Use a black background, allow skipping and proceed when loading completes or playback fails. Adding the file alone does not start a decoder. A 120 Hz display and sufficient decoding and upload capacity are needed for full cadence. A host can drop late video frames.

## Art direction

The built-in scenes are `ocean` and `mountain`. Pass a trusted WGSL file to `--scene` for a custom game. Define `fn scenery(p: vec2f, t: f32) -> vec3f` returning display RGB in 0–1. Time is in seconds. Coordinates are in screen heights with positive Y up and the horizon at 53.5% from the top. Wider frames reveal more scenery at the sides. Keep the center clear for the lettering. See [the mountain example](mountain.wgsl) and [shared helpers](common.wgsl). The title pass owns the wordmark, fade and conversion to the sRGB target.

Use `--size 2560x1080` or `--size 3440x1440` for exact ultrawide variants. The exporter enforces the engine video limits. For a still, run the example with arguments `930 1 ocean 3840 2160` and pipe stdout as one raw RGBA frame. The first two arguments are the starting frame and frame count.

## Startup budget

Keep the scene source in the game production pipeline. Distribute one movie rendition or a still for each build. A 4K RGBA8 frame is about 31.6 MiB. At 120 fps this is about 3.7 GiB/s before additional copies. A 1080p30 frame is about 7.9 MiB and the same calculation gives about 237 MiB/s. A small compressed file does not guarantee smooth playback. Use a still for hosts missing the decoder or with tight memory and startup budgets.

To check whether live rendering is viable, run the following with the same adapter and scene as the game.

```sh
cargo run --locked -p engine-render-wgpu --example farwake -- 660 181 ocean 3840 2160 measure
cargo run --locked -p engine-render-wgpu --example farwake -- 660 181 ocean-reuse 3840 2160 measure
```

The first frame warms up and synchronizes. The reported time covers the next 180 offscreen submissions and a single final readback. It excludes initial pipeline creation, presentation, encoding and game loading. It measures elapsed time, not GPU timestamps. A 120 Hz refresh interval is 8.33 ms.

With `--scene ocean-reuse`, one sky pass supplies both the direct view and a bilinear reflection. The title and water still run at native resolution. At 4K this adds two 3864 × 1157 RGBA8 buffers (about 34 MiB together), a depth attachment and a GPU copy. The default `ocean` evaluates the reflected rays directly, avoiding quantization and smoothing of small reflected highlights.

On a Windows RTX 5080 with Vulkan, five alternating runs of the commands above gave medians of 39.815 and 21.117 ms/frame respectively. Comparing the raw RGB output on frames 0, 110, 275, 660, 833, 900, 960, 1020, 1080, 1140 and 1199 gave at most 0.213 mean absolute error on a 0–255 scale per frame. The largest individual channel difference was 43. Both paths produced identical frames during the title hold and final fade. Prefer a movie or still for startup, especially while the game loads.
