# Vulkan Ray Reconstruction

Use the [NGX build setup](dlss.md) with the official DLSSD headers and runtime.
The adapter checks for `nvngx_dlssd.dll` on Windows or
`libnvidia-ngx-dlssd.so.310.9.16` on Linux. Supply a trusted runtime directory.
A library header check catches format mistakes and does not authenticate code.

Pass `Feature::RayReconstruction` to `create_device_for_features`, then call
`RayReconstruction::new` with that device, its queue and the same options.
The session checks NGX feature 13 and asks DLSSD for the render size.
An unavailable adapter, missing runtime or unsupported device returns
`Error::Unavailable`. Preserve ordinary rendering when setup or evaluation fails.
For the desktop renderer, follow the [Ray Reconstruction host setup](desktop-ray-reconstruction.md)
to opt in and check the active backend.

## Producing a frame

Use the six views from `inputs()` at `status().render_size`, in this order.

| Input | Format | Value |
| --- | --- | --- |
| Noisy lighting | RGBA16F | Linear HDR before tone mapping, pre-exposure 1, automatic exposure |
| Depth | R32F | Hardware depth, 0 near and 1 far |
| Motion | RG16F | Current to previous in render pixels, excluding jitter |
| Diffuse albedo | RGBA16F | Linear diffuse reflectance |
| Specular albedo | RGBA16F | Linear specular reflectance |
| Normal and roughness | RGBA16F | World-space unit normal in xyz and roughness in w |

Submit all producers to the session queue. Supply unjittered world-to-view
and view-to-clip transforms as 16 row-major floats each. Pass projection jitter
in render pixels, motion scale [1, 1] for pixel vectors and positive frame time
in milliseconds. Set reset on camera cuts. The first evaluation resets
automatically. Inspect `last_reset()` for the flag passed to DLSSD.
Recreate the session on resolution or quality changes.

The session fixes formats, extents, device and distinct output by construction.
It cannot check the semantic contents of the pixels. Destroyed staging textures
fail validation. Evaluation copies into private targets and waits for GPU
completion before returning the separate RGBA16F output at the requested size.
Replace the session after a native or GPU error.

## Hardware check

With the SDK build environment, `NGX_RUNTIME_DIR`, `NGX_LOG_DIR` and a supported
NVIDIA Vulkan device, run
`cargo test -p engine-dlss --features ngx-vulkan --test reconstruction_gpu -- --ignored --nocapture`.
This opt-in check exercises synthetic lighting, reset, readback and teardown.
It does not measure image quality.
