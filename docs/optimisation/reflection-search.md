# Early reflections in a moving hall

Use `AcousticsService::with_reflection_cache(config, publisher)` to enable
cached discovery for synchronous or threaded propagation. The ordinary
`AcousticsService::new` constructor keeps exhaustive sorting. Both run on
the CPU regardless of the late-field backend. No adapter features are needed.

For direct queries, retain one `engine_acoustics::image_source::ReflectionCache`
per source and call `search` with the same arguments as `image_sources`.
The service owns one slot per traced source position in request order, up
to 64. Reordering sources can reduce hits. A slot stores up to 64 plane
indices and one distinct third-order triple per discovery ray at most.
A new world build, successful dynamic transform, different source position
or changed image-source settings causes rediscovery on the next search.
Even pinned world revisions and independently edited clones remain distinct.

Every query tests each path against the current listener and scene. A heap
retains at most K validated paths, with K capped at 64 by the service.
Higher summed squared band gain wins, followed by shorter delay and then
lexicographically smaller plane sequence. Output is sorted by delay and
sequence. Only retained sequences need output vectors.

## Reproduce the CPU comparison

These commands await hosted verification.

```sh
cargo test --locked -p engine-acoustics --test image_sources --test service --example opt_reflection_search
cargo run --release --locked -p engine-acoustics --example opt_reflection_search
cargo run --release --locked -p engine-acoustics --example opt_reflection_search -- --full
```

The smoke run uses three bays, eight frames, two sources, order two and
64 rays. The full run uses a 32 by 12 by 80 metre hall with 20 bays,
pillars, alternating hard and absorbing panels and a sliding door.
Seed 73 sets panel parity. Over 120 frames the listener walks down the
aisle, one source advances every four frames and the door opens halfway.
The sweep crosses one and eight sources, orders one through three, and
256 and 2,048 rays, retaining eight paths per source.

Before measurement, an untimed pass compares complete ordered paths and
records deterministic hit counts and peak retained cache bytes, including
slots and boxed slices. This excludes temporary allocations and allocator
overhead. Each measured frame hashes all path fields including gain and
delay bits. Follow the [replay protocol](timings.md) for host labels,
warmup, repetitions and variation. The JSON array includes per-run p95
search time for all sources together and counts above a 60 Hz update
budget. Frame `audio_ns` excludes hashing and `work` counts returned paths.
The budget covers search alone. Mixer deadlines and late-field impulse
histograms require separate measurements. Process RSS and allocation
counts are unavailable. No speedup or deadline compliance is established.
