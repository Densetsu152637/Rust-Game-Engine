#!/usr/bin/env bash
# Download the pinned DirectX Shader Compiler release into <dest-dir> and verify its
# SHA-256 checksum. Prints the path of the archive on stdout; progress and errors go to
# stderr. Exports nothing: the caller sets ENGINE_DXC_ARCHIVE to the printed path, and
# `engine project package` on Windows takes dxcompiler.dll and its licences from it.
#
# The pin is repeated in crates/engine-tooling/src/packaging/dxc.rs, which checks the
# archive again; a test there compares the two. To bump it, change both.
set -euo pipefail

URL=https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/dxc_2026_11_26.zip
SHA256=c3a3a2ae487b80907671eb2b141749a875fe316f50de228d1bf20eb96374f113

if [ "$#" -ne 1 ]; then
  echo "usage: fetch-dxc.sh <dest-dir>" >&2
  exit 2
fi
dest=$1
mkdir -p "$dest"
dest=$(cd "$dest" && pwd)
archive="$dest/$(basename "$URL")"

curl --fail --location --silent --show-error --retry 5 --retry-all-errors \
  --output "$archive" "$URL" >&2
if ! printf '%s  %s\n' "$SHA256" "$archive" | sha256sum -c - >&2; then
  rm -f "$archive"
  exit 1
fi
# Git Bash on Windows: a native program needs the drive letter form of the path.
if command -v cygpath >/dev/null 2>&1; then
  archive=$(cygpath -m "$archive")
fi
printf '%s\n' "$archive"
