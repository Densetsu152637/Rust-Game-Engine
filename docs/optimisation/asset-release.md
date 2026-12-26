# JPEG textures and macOS release identifiers

The [asset pipeline](../asset-pipeline.md) accepts JPEGs in external files,
base64 data URIs and buffer views. Use PNG for transparent textures. Changing
the compressed file size leaves the decoded budget unchanged. A 2 × 1 texture
occupies eight bytes of RGBA8 in either format.

The importer regression generates one JPEG and references it through all three
source types. The three images must fit a 24-byte output budget and fail at
23 bytes. Separate checks cover corrupt headers, dimension limits and exact
PNG output.

For [desktop packaging](../desktop-packaging.md), set the optional Release
workflow input `bundle_id` to override the macOS identifier. Keep it empty to
use the project-derived default. The macOS smoke tests read the identifier
after archive extraction and verify code signatures separately. They require
macOS and do not establish Developer ID signing or notarisation.
