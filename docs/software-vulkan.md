# Software Vulkan on hosted Linux

Use **Actions → Software Vulkan → Run workflow** to compare Mesa Lavapipe
and [VROOOM](https://github.com/google/vrooom/blob/3bfc62c3486a3b49153dcc4c8bd8ceecf47d2ac7/README.md)
without a discrete GPU. Pull requests touching the [workflow](../.github/workflows/software-vulkan.yml),
[measurement script](../scripts/ci/software-vulkan.sh) or the selected pixel,
compute and ray test files also run it.
This optional experiment leaves the required suite and shipped runtime unchanged.

The workflow builds the engine tests once and runs them sequentially on one
Ubuntu runner. It selects one ICD at a time with `VK_DRIVER_FILES`. The Mesa
package comes from Ubuntu. The second checkout builds a pinned VROOOM release
with its lockfile. Neither driver is installed by the game.

VROOOM reports a zero Vulkan conformance major version. The comparison sets
`ENGINE_BUILD_VULKAN_PROBES=1` only while compiling its test binaries. In that
debug build, only a Vulkan probe requesting a VROOOM device enables wgpu's
`ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER` flag. The test-only ray probe makes
the same selection. This permits enumeration without claiming conformance.

For both drivers, these headless tests bound wgpu's default device limits
by the selected adapter's capabilities, including buffer alignment. This
avoids requesting eight color attachments for a single-target sprite pass
on VROOOM, which reports five. The ray test then requires wgpu's minimum
acceleration structure limits. Explicit engine requirements and shader
validation still apply. The logs include the requested limits.

## Observed results and limits

**The full engine ray self-test requires seven compute storage buffers.**
VROOOM exposes six. The scene binds five buffers and the full test adds
both input rays and output hits. The direct visibility check supplies its
two rays in the shader, so only the output needs another buffer. It requires
one hit and one miss on both drivers. The full test still runs on devices
with at least seven buffers and reports unsupported below that threshold.

In [the initial comparison at 7537922f](https://github.com/Densetsu152637/Rust-Game-Engine/actions/runs/51896012855/job/160448231035)
both drivers passed five identical repeats per driver and the compute check.
Lavapipe matched 512 hits and 2,661 misses. VROOOM failed pipeline creation
at the seven-buffer limit. That run predates the direct visibility test.
Only scenes 4 and 5 differed between drivers. Each of their 4,096 pixels
was RGBA (187, 187, 0, 255) on Lavapipe and (188, 188, 0, 255) on VROOOM.

| Driver | Pixel process elapsed, seconds | Peak resident memory, KiB |
| --- | --- | --- |
| Lavapipe | 0.08–0.19 | 120,092–127,164 |
| VROOOM | 0.14–0.15 | 263,064–263,688 |

These ranges describe five short CPU processes on one hosted runner.
They include setup and PNG encoding and cannot establish game frame rates
or a general driver speed ranking.

## Reading the software-vulkan artifact

Download the artifact within seven days. Each driver's directory includes
its version, selected ICD manifest, Vulkan summary and wgpu adapter log.
Check the failing step if setup stopped before those files were produced.

* **Rendering** requires the selected Vulkan device name to match the renderer.
  Each numbered directory contains six 64×64 RGBA PNGs in order of sprite,
  text, depth test, disabled depth test, blending and reordered draws. The
  [parity test](../crates/engine-desktop/tests/backend_parity.rs) checks pixel
  values and resource handling. The script checks every PNG against run one,
  records SHA-256 hashes, and marks five successful trials with `pixels-complete`.
  When both markers exist the workflow compares both drivers' first runs,
  even if a later feature probe failed. Probe failures still fail the job.
  Repeats must be byte-identical. Across drivers, `comparison.log` records
  counts for each differing pair of decoded RGBA values. Only scenes 4 and 5
  admit the specific pair above, in either order, within the existing blend
  oracle. All other differences, missing images or skipped comparisons fail.
* **Cost** appears in each `pixels-*.log`. Compare the range across five
  processes, including adapter setup, readback and PNG encoding. Elapsed time
  is in seconds and peak resident memory in KiB. Builds are excluded. Shared
  runner load, cache warming and fixed driver order can affect these samples.
* **Features** appear in `compute.txt` and `ray_query.txt`. Only a missing
  wgpu capability counts as unsupported. Advertised features must pass the
  cube sampling compute readback or direct ray-query check. Both require the
  named Vulkan CPU adapter. Compute verifies all 30 cube samples. Ray query builds
  acceleration structures and checks visibility, then runs the full CPU
  reference comparison where supported. Production hardware ray tracing
  still excludes CPU adapters. A
  timeout, missing test or failed assertion fails the job. A software ray
  query pass exercises the engine path and says nothing about hardware speed.

Treat a partial artifact as diagnostic evidence only. Check the run for the
revision being evaluated before relying on this experimental procedure.
