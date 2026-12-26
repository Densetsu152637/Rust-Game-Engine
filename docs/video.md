# File video playback

`engine-video` decodes real local media using configured FFmpeg and ffprobe executables. The engine does not download, bundle, or install them. Supply trusted executable paths with `DecoderTools`; bare defaults resolve `ffmpeg` / `ffprobe` through the host PATH. `DecoderTools::discover()` applies the lookup order below for a packaged game that ships its own copy; the engine itself never bundles FFmpeg.

Fallible calls return `engine_video::VideoError`, a `#[non_exhaustive]` enum (invalid request, invalid media, limit, tool start, I/O, audio stream, playback) whose `Display` text is the failure message.

Lookup order when the host builds its tools with `DecoderTools::discover()` (the runtime does not call it itself; each tool separately): the `ENGINE_VIDEO_FFMPEG` / `ENGINE_VIDEO_FFPROBE` environment variable when non-empty; then `tools/ffmpeg[.exe]` / `tools/ffprobe[.exe]` in the running executable's directory, and for an executable inside a macOS `<X>.app/Contents/MacOS`, `Contents/Resources/tools/`; then the bare name through `PATH`. Only existing files match a `tools` entry (symlinks are followed). The order is the pure `engine_video::tools::resolve_tool`, unit-tested with injected paths. Missing executables and unsupported media return errors. FFmpeg 7.0.2 was exercised; installed build codecs determine which encoded streams work.

The host can use `VideoPlayer::open(path, tools, Some(audio.control()))` directly, call `poll()` every rendering tick, and upload returned RGBA8 pixels. `pause`, `resume`, `seek(seconds)` and `stop` control playback. Dropping the player closes both decoder subprocesses and the voice. An audio-bearing file requires `AudioControl`; there is no silent success fallback when audio output was omitted. An offline audio engine must be mixed by the caller to advance its source clock.

For authored projects, register a `video` asset and an `engine.VideoPlayer` custom component (version 1) with `asset`, `stream`, optional `captions` caption-track ID, and `autoplay`. Insert `video::RuntimeVideos::new(tools)` in the runtime world before its first tick. This is explicit host opt-in; ordinary runtime loading never launches a decoder. Use `stream:<stream>` in the `MeshMaterial.texture` field of a 3D mesh or in the `texture` field of a 2D sprite ([Video on 2D sprites](#video-on-2d-sprites)). The runtime creates a CPU `TextureStreams` stream, uploads due frames before captions advance, and removes playback when the owning entity/component disappears. Stopping or failing an attached player also stops its caption track. Runtime shutdown closes all playback. Inspect/control an attached player through `RuntimeVideos::player` / `player_mut`. Up to eight attached players are admitted; stream names must be unique and unoccupied. MCP `asset_list(kind="video")` and `asset_info` expose catalogue entries; `component_set` authors the component. These authoring operations preserve existing path/size checks and never execute a decoder or infer media metadata. Component changes restart playback. `autoplay: false` leaves the component inactive.

`video::caption_clock(&player)` supplies the same `CaptionClock` used by the authored adapter. Audio-bearing playback uses the mixer's submitted PCM source clock, including pause and underrun holds, and retains the final drained snapshot. It is **not** a hardware presentation timestamp. Silent playback uses a monotonic `Instant` clock, frozen on pause and clamped to duration. Caption clock clones track seek/restart and return `None` after stop/failure. Failed seek startup publishes a terminal error through both `snapshot()` and `poll()`; a standalone player can recover through a later successful seek after restoring a missing file. The authored runtime retains its existing fail-stop tick contract: a playback error shuts down the runtime and its video/caption resources. Call `poll()` regularly to surface decoder errors and present due video frames. Late video frames are dropped to catch up. The decoder extends the final image over any audio-only tail, including seeks into that tail; short audio is padded with silence through the video end. Playback ends when the video queue is exhausted and the audio source has drained (or the silent clock reaches duration).

## Video on 2D sprites

`SpriteRenderer.texture` takes a catalog texture ID or `stream:<name>`, the same texture streams that 3D materials sample; nothing else distinguishes a video sprite. For example, with a player whose `stream` is `movie`:

```json
{"Transform": {"position": [0, 0, 0]}, "SpriteRenderer": {"texture": "stream:movie", "size": [16, 9]}}
```

`size`, `pivot`, `tint`, `layer`, `visible`, `source` and `frames` work as for a catalog texture. Rectangles are in pixels of the stream, and one outside the stream size fails extraction with `asset.sprite.rectangle`. The sprite does not take the video's aspect ratio; choose `size` to match. The scene is validated by stream name only (1 to 64 bytes of `[A-Za-z0-9_.-]`, else `project.asset.stream`), because streams exist only at runtime. The `stream:` prefix is reserved in this field: a catalog texture whose ID starts with it cannot be named by a sprite. `MeshMaterial.texture` on a sprite entity still replaces the texture of a drawn sprite and also takes a stream.

What a sprite shows depends only on the stream:

| Stream | Sprite |
| --- | --- |
| Unknown: not created yet (before the first tick, or `autoplay: false`), or a misspelled name | Not drawn; other draws and extraction are unaffected |
| Created, no frame decoded yet | Drawn with a transparent texture |
| Playing | The newest due frame |
| Paused or stopped | The last frame uploaded; a seek while paused shows the frame at the target |
| Ended | The last frame, until a seek restarts playback or the player is removed |
| Removed with its player | Not drawn |

This differs from `MeshMaterial.texture`, on a mesh or a sprite, where an unknown stream fails extraction with `render.texture_stream.unknown`.

The desktop renderer keeps one texture per CPU stream for its sprites and writes each new frame into it. With an active 3D camera the frame is also uploaded to the texture the 3D materials sample, so a stream costs two uploads per new frame there. External streams (`TextureStreams::create_external`) are copied on the GPU into the sprite texture each frame. `Runtime::extract_frame` returns no streams, so an external stream is transparent when only that frame is rendered; use `extract_scene_frame`.

## Timing and decoding

The FFmpeg `fps` filter normally resamples video to **30 frames per second**. For files without an audio stream, the decoder uses **120 frames per second** when ffprobe reports both `r_frame_rate` and `avg_frame_rate` as `120/1` for the first video stream. The first frame timestamp is the later of the preceding seek grid point and the first video grid timestamp. Subsequent frames advance by one interval at the selected rate, even for variable-rate input. Seek restarts decoding from the file with an output-side accurate trim. Audio seeks to the requested sample. For seeks after video begins, video starts at the preceding grid point at the selected rate so the containing frame is available while paused. FFmpeg normalizes nonzero container origins; the decoder retains delayed audio as silence and delays video presentation until its first normalized frame timestamp. Duration uses selected stream end times when available, Matroska segment end minus its start otherwise, and MOV elapsed duration as fallback; audio uses resampling to insert initial silence and is padded to the file duration. Video is fixed-size 8-bit CPU RGBA upload without HDR tone mapping; no hardware decoding, zero-copy import, network streaming, DRM, or audio device latency compensation is claimed.

Accepted demuxers are MOV/MP4 and Matroska/WebM. Playlist demuxers are excluded, nested protocols are restricted to `file`, and MOV external data references remain disabled by the decoder default. These restrictions reduce file indirection; the decoder is **not sandboxed** and untrusted files still enter FFmpeg's native parsers. Hosts remain responsible for trusted executable provisioning and FFmpeg license obligations.

Limits: regular local files, duration at most 24 hours, 4096 pixels per edge and 8,388,608 pixels/frame. Probe output is capped at 64KiB with a ten-second deadline. Each player has three queued RGBA frames, one pending frame and worker staging (plus renderer-owned pixels), and a half-second 48kHz stereo PCM ring with an 8KiB byte staging block and an 8KiB float conversion block. Pipes apply backpressure; cancellation kills/reaps children before joining readers. FFmpeg's internal codec allocations are outside the Rust queue limits (`-max_alloc` bounds a single allocation only). Open/probe and seek are synchronous host operations; avoid placing them on an audio callback.

Run focused integration checks with explicit trusted binaries:

```powershell
$env:ENGINE_VIDEO_FFMPEG = 'C:/tools/ffmpeg.exe'
$env:ENGINE_VIDEO_FFPROBE = 'C:/tools/ffprobe.exe'
cargo test -p engine-video -j1 -- --include-ignored --test-threads=1
cargo test -p engine-project --test media -j1 -- video:: sprite_streams:: --include-ignored --test-threads=1
cargo test -p engine-desktop --test gpu_video_sprite -j1 -- --include-ignored --test-threads=1
```

The last command also needs a GPU. Real decoder tests generate synthetic lossless media locally; they are ignored by default so a missing external tool cannot be confused with a passed decoder check.

Decoder command behavior is based on the [FFmpeg CLI](https://ffmpeg.org/ffmpeg.html), [format restrictions and MOV defaults](https://ffmpeg.org/ffmpeg-formats.html), and [protocol whitelist](https://ffmpeg.org/ffmpeg-protocols.html).
