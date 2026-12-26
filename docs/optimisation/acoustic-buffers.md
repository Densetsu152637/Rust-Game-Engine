# Acoustic dispatch buffer reuse

Hosts can put `Box::new(GpuBackend::compute(options).with_buffer_reuse())`
in `ServiceConfig.backends` with `ServiceMode::Threaded`. The same builder works
on the Vulkan ray-query backend. Select the corresponding backend preference.
The service adds the CPU fallback and exposes the active tier and fallback
reason in its status. Unmodified backends allocate fresh buffers. Keep
synchronous trace and probe calls off the mixer thread.

Each backend keeps one completed set of six buffers. Settings, jobs and probes
are overwritten for the active prefix. Histogram and counter atomics are
cleared before reuse. Only active bytes are copied and mapped. Each capacity
grows independently within the existing dispatch limits of 64 pieces, 8,000
bins and 65,536 probe rays. Bind groups follow the current scene. A timeout
drops the entire set and the queue guard refuses another dispatch until the
previous submission completes. Device failure and reinitialization discard
cached buffers.

## Verification

These commands await CI or hardware verification. The default tests include
CPU fallback after denied hardware ray query and a small CPU hall replay.
The ignored tests and example require a non-software Vulkan, DX12 or Metal
compute adapter passing the backend self-test. No ray-query feature is needed.

```sh
cargo test --locked -p engine-acoustics-gpu --test buffers
cargo test --locked -p engine-acoustics-gpu --example opt_acoustic_buffers
cargo test --release --locked -p engine-acoustics-gpu --test buffers -- --ignored
cargo test --release --locked -p engine-acoustics-gpu --test parity timeout -- --ignored --test-threads=1
cargo run --release --locked -p engine-acoustics-gpu --example opt_acoustic_buffers
cargo run --release --locked -p engine-acoustics-gpu --example opt_acoustic_buffers -- --full
```

Follow the [comparison protocol](timings.md). Record revision, compiler and
host with the JSON. Seed 3917 drives a four-frame cycle in a 48 × 9 × 32 m
hall with 44 pillars, reflective and absorbing panels and a sliding door.
Sources and listener move. Smoke uses eight frames. Full uses 120 frames,
99,372 room triangles plus fixtures, one to eight sources, one to sixteen
bounces and 2,032 to 65,536 rays per source. Digest comparison covers each
histogram and its metadata. A mismatch aborts the comparison.

Each entry in `audio_runs` corresponds in order to one measured replay run.
Its p95 is wall-clock time from calling the GPU trace to receiving decoded
histograms, including dynamic updates and GPU waits. Raw samples use
`audio_ns`. Work counts traced segments. Allocations count explicit dispatch
and readback GPU buffer creations only. Driver staging, scene resources,
bind groups and CPU allocations are excluded. GPU timestamps and memory
measurements are unavailable.

A concurrent offline mixer renders eight looping spatial voices at 48 kHz
in 240-frame blocks. A block finishing after its scheduled 5 ms deadline
counts as a miss and resets the schedule. Counts include scheduler delays.
Each run owns deadlines at or after its start and strictly before its end.
The replay joins the mixer before tallying, so a block finishing after the
run still counts against its scheduled deadline. The replay fails if the
one-million-block history fills.
The independent mixer measures contention only. It does not consume the
replayed histograms or measure a physical audio device. A run with zero
blocks gives no deadline evidence. No speedup or deadline result is claimed.
