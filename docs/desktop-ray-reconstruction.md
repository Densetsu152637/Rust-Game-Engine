# Desktop Ray Reconstruction

Set `DlssConfig.ray_reconstruction` to `true` before device creation. Use the
[DLSS build setup](dlss.md) and the official DLSSD runtime. Request
`UpscalerMode::DlssSr` or `AutoTemporal` with the desired quality, and enable
hardware ray tracing on the first frame. The host config defaults to false.
Existing Rust literals can use `..Default::default()` for the new field.

For a custom host, call `prepare_ray_tracing` before `request_upscaler_gpu`
with the same Vulkan options. Pass the returned GPU and device to
`GpuRenderer::with_upscaler_device` and record the RT request with
`note_ray_tracing_request`. Recreate the device to change the opt-in.

In this mode the host requests DLSSD instead of SR. Frame Generation is
disabled on that device and its status explains the limitation. A successful
frame reports `UpscalerBackend::DlssRr` in `GpuRenderer::upscaler_status()`.
The individual RT effects report conventional denoising off. Their raw
signals feed the opaque lighting pass. Reconstruction consumes the combined
linear HDR scene, depth, motion and matching material guides before post
processing and HUD composition. Call `reset_temporal_history()` on camera
cuts. A change of quality or viewport size recreates the session.

Without a successful hardware trace and compatible guides for the same
view, evaluation serial and render size, the host falls back and tries again
on the next eligible frame. Material decals and a disabled opaque pass
prevent guide production. Setup and evaluation failures persist for the
failed size and quality. Inspect `fallback_reason` for the cause.
The fallback uses conventional RT settings with native resolution or the
native temporal resolve for `AutoTemporal`.

## Hardware check

With the official SDK, runtime and a Vulkan ray-query GPU, run the following
opt-in check (unverified here).

```sh
cargo test -p engine-desktop --features dlss --test ray_tracing reconstructs_rt_lighting -- --ignored --nocapture
```

With ambient occlusion active, it compares the floor near a red wall with
diffuse GI off and on. It checks history resets, verifies that an overlay
error preserves the committed scene history on the next frame, then disables
the guide pass to verify conventional fallback.
