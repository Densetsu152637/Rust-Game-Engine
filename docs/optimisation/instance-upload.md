# Measuring instance uploads

For renderer developers, call `pipeline.set_incremental_uploads(true)` on
a `ScenePipeline`. Full uploads remain the default. Existing mesh grouping
stays enabled independently. Use `pipeline.set_mesh_batching(false)` for
a reference draw per agent. Leave grouping disabled when opaque surfaces
overlap at equal depth and the winner must follow the renderer's sorted ID
order. Grouping can reorder different opaque materials. Transparent draws
keep their back-to-front order in either mode. Disabling grouping can exceed
the Hi-Z indirect batch budget
and select direct rendering. Inspect `ViewReport.visibility.fallback`.

`pipeline.instance_uploads(view)` reports instance bytes and queue writes
at the latest preparation, including the extra opaque upload on the original
Hi-Z path. The buffer count covers new instance storage, compaction output,
two argument buffers and batch metadata. Counts exclude masks, material
uniforms, bind groups, driver allocations and metadata payload bytes.

A view compares all 208 bytes of each sorted record, including previous
transforms. Changed picking IDs, length changes, buffer growth, more than
half the records changing or more than 64 separate writes trigger one full
upload. ID collisions cannot hide differing bytes. Empty views retain the
existing dummy record. The mirror follows queued writes even on abort,
while motion history advances on commit.

The tradeoff is a linear scan and two retained CPU record vectors per view
plus source indices. Hi-Z reads the opaque prefix of the same GPU buffer.
The pipeline submits each view before preparing it again, so queue writes
follow older reads. Each view owns its compaction storage. The standalone
adapter still gives every encode independent storage. Disable incremental
uploads and render the view again or forget it to release the caches.
No additional GPU features are required.

## Reproduction

These commands await validation. Follow [the replay protocol](timings.md)
for build, host and noise reporting.

```sh
cargo test --locked -p engine-render-pipeline --lib instance_upload
cargo test --locked -p engine-render-pipeline --example opt_instance_upload
cargo run --release --locked -p engine-render-pipeline --example opt_instance_upload
cargo run --release --locked -p engine-render-pipeline --example opt_instance_upload -- --full
cargo test --release --locked -p engine-render-pipeline --test gpu_hiz_consumer incremental_instances -- --ignored --test-threads=1 --nocapture
```

The JSON array covers 256 agents for four frames in smoke mode or 10,000
and 60,000 agents for 30 frames each in full mode. For uploads, work counts
writes into a CPU buffer and allocations count only staging vector capacity
growth. The destination is validated against every generated record. Compare
static, 32 moving, all moving and reversed order separately. For draws, work
counts draw commands planned with one or sixteen materials. The replay
checks opaque survivors under moving masks and exact transparent order.
Encoding measures CPU planning or byte copying. GPU and memory samples
are unavailable in this replay.

The ignored tests require a real adapter supporting Hi-Z, indirect execution,
64-lane compute and six storage bindings. They compare submitted images
across two views without intermediate readback and check grouped versus
individual draws at both full sizes. No performance result is established.
