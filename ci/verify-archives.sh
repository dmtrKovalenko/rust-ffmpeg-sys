#!/usr/bin/env bash
# Links and runs the tests with every archive in a directory that is made for this machine.
# usage: verify-archives.sh <directory>
set -euo pipefail

directory="$(cd "$1" && pwd)"
if command -v cygpath >/dev/null; then directory="$(cygpath -m "$directory")"; fi
target="$(rustc -vV | sed -n 's/^host: //p')"
export FFMPEG_BINARIES_URL="file:///${directory#/}/ffmpeg-{key}.tar.gz"
FFMPEG_BINARIES_CACHE="$(mktemp -d)"
export FFMPEG_BINARIES_CACHE

count=0
for archive in "$directory/ffmpeg-$target-"*.tar.gz; do
  name="$(basename "$archive" .tar.gz)"
  features=build,static,build-portable
  case "$name" in *-gpl-*) features+=,build-license-gpl ;; esac
  case "$name" in *-x264*) features+=,build-lib-x264 ;; esac
  case "$name" in *-x265*) features+=,build-lib-x265 ;; esac
  case "$name" in *-videotoolbox*) features+=,build-videotoolbox ;; esac
  case "$name" in *-vulkan*) features+=,build-vulkan ;; esac
  echo "::group::$name"
  cargo test --features "$features" 2>&1 | tee verify.log
  echo "::endgroup::"
  # and not compiled from source
  grep -F "Using prebuilt FFmpeg binaries" verify.log | grep -F "${name#ffmpeg-}"
  rm verify.log
  count=$((count + 1))
done
echo "verified $count archives for $target"
test "$count" -gt 0
