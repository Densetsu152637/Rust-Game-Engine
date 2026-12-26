# Restarting with cached distant geometry

Hosts can insert `engine_project_world::world::streaming::ProxyCache` into the
Bevy world before the first streaming tick. With no resource the existing
file-keyed partition LRU and authored manifest defaults remain in effect.
Use `ProxyCache::new(&directory, 64 << 20, 128 << 20)` for a 64 MiB shared
mesh buffer cache and a 128 MiB disk cache. Zero disables the corresponding
tier. Supply an existing private writable directory outside the project.
Use a path without links or parent traversal and restrict access to the host.
Unix opens components without following links and uses the retained directory
descriptor for all entry operations. Windows pins directory handles without
delete sharing and rejects reparse points. The cache owns
`.hlod-lock`, temporary files and 64-hex-digit `.hlod` entries in that directory.
A busy, missing, linked or read-only directory disables persistence. Inspect
`disk_available()` and the counters from `stats()` to detect fallback.

Each request reads the selected proxy and the cell document. Unchanged
displayed proxies require no request. The versioned key covers the project,
resolved mesh path, scene path, both byte snapshots, manifest proxy settings
and selected level. Edits to embedded transforms or material bindings
invalidate on the next request. Rebuild authored HLOD files when external
material or source assets change. The cache stores the decoded cell-local
proxy, with no gameplay data, origin offset or material assets. It performs
no simplification or live reload. A missing scene bypasses both tiers.
A missing mesh follows normal streaming failure and handoff handling.

The shared LRU retains at most 256 meshes, counting vector capacities.
Displayed geometry remains independently owned by entities. Source snapshots
(64 MiB mesh and 16 MiB scene), transient decoding buffers, map metadata and
live geometry are outside the retention budget. A binary entry holds at most
68,000,048 bytes. Its checksum binds the payload to the source key and detects
corruption. It does not authenticate a malicious writer. Reads check lengths,
finite values and triangle indices. Misses decode the original snapshot.
An exclusive lock serializes writers. Oldest files go first to fit the
incoming temporary file within the disk budget and the 256-entry cap.
Publication syncs and renames a same-directory temporary file. Cache errors
leave the source loader usable. Reads, checksums and publication are synchronous.

## CPU replay

Unverified commands for hosted runners, with no GPU requirements.

```sh
cargo test --locked -p engine-project-world proxy::cache
cargo run --release --locked -p engine-project-world --example opt_world_cache
cargo run --release --locked -p engine-project-world --example opt_world_cache -- --full
```

A separate process primes the warm directory and exits. Each measured run
starts a fresh resource. The baseline gets an empty directory, the candidate
the primed one. The camera visits four hill tiles and returns, or 32 tiles
of 128 by 128 quads with `--full`. The [replay protocol](timings.md) checks
vertex and index digests before comparing timings. Extraction includes source
reads, decoding and cache I/O. Work counts triangles. The JSON `io` array
pairs with the measured runs in order and reports source and disk bytes,
cache hits, parses and retained capacity. Directory setup, process startup
and priming are outside the frame timer. The OS page cache remains active.
This isolates proxy loading. Full flight, simulation, worker scheduling,
rendering and upload measurements belong to the integrated workload.
No performance result is established.
