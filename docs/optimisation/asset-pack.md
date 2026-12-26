# Reading packaged graphics

Packaging validates the staged project and cooks every declared mesh and texture.
An authored LOD is a separate mesh ID. The source stays in the package for CPU
consumers and the eager loaders. Models, animations, dynamic geometry and texture
streams stay on their existing paths. Packaging requires additional disk space
for the uncompressed data, row padding, mip chain and index. A name collision
fails staging. Use a fresh private staging directory for each cook. On Unix,
the finished pack receives mode 0644 before publication. Source permissions
stay unchanged. Directory exports retain source modes, so other accounts
also need read access to the packaged originals to check freshness.

For content roots, register the mount on the staged project, then call
`engine_project::content::graphics::cook(&project, "@mount/id")` for each
requested asset. Runtime mounts are unknown to the standard package command.
The output goes into the project root, leaving mounted files untouched.
The filename is `graphics-<BLAKE3 of full UTF-8 ID>.pack`.

## Worker contract

1. Call `Pack::open(&project, id)` on an I/O worker. This checks the source by
   streaming all its bytes through BLAKE3. Cache `digest()` only for that source
   generation. `Pack::open_known(&project, id, digest)` checks resolution and the
   index without reading the source payload. Invalidate on edits, mount changes
   and package changes. Discard completions for a retired generation.
2. Use `layout()` for bounds and allocation sizes. Account for descriptor and
   digest storage with `metadata_bytes()` in addition to the pack object.
   Filter `chunks()` by stream. Reserve each chunk's bytes against the global
   staging budget before reading. A single chunk uses at most 65,536 bytes.
3. Call `pack.read(index, &mut staging)`. Submit only the verified prefix on
   success. For a mip, divide offset and byte count by pitch for starting row
   and row count. For buffers use the byte offset directly. Release staging
   after transfer completion. Never expose a partially loaded asset on failure.
4. Missing or rejected packs return errors. The existing `load_mesh` and
   `load_texture` paths remain available for explicit eager fallback. Both
   fallback and cooking require full source decode. The pack API owns no
   scheduler, GPU storage or residency policy.

## Version 1

A 1,024-byte header holds a 32-byte BLAKE3 checksum of the remaining
space-padded JSON, which contains version, source digest and layout. Bounds
and counts follow the source loaders. Offsets and lengths derive solely from
validated dimensions, strides and the fixed window. Payloads follow in order.

- Meshes store 48-byte little-endian EngineVertex records with zero normals
  when absent, optional float2 UV2 and u32 indices. Metadata includes the
  local bounding box and normal flag.
- RGBA8 rows are zero-padded to multiples of 256 bytes. Each successive
  mip halves each dimension rounded down to at least one pixel. Center
  sampling from the original matches desktop material residency. Select
  linear or sRGB views according to the material.

The trailer contains one BLAKE3 digest per chunk and a final digest covering
header and digest table. Opening checks exact length and the index. Payload
integrity is checked on demand, including padding. These checks detect
accidental corruption. They do not authenticate an untrusted package author.

## Hosted checks

Pending execution on CI. Run `cargo test --locked -p engine-project-core content::graphics`.
For the CPU replay run
`cargo run --locked --release -p engine-project-core --example opt_asset_pack`
and append `-- --full` for 4096 by 4096 instead of 256 by 256.
The [replay protocol](timings.md) compares full PNG decode to opening a known
generation and reading all base chunks. Both hash the same unpadded pixels
(the fixture widths already align). Work counts loader calls or chunk reads.
This excludes initial source verification and GPU upload. No adapter is
required. The fixture does not measure peak process memory or establish a
performance gain.
