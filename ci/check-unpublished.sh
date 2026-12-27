#!/usr/bin/env bash
# Fails when the version in Cargo.toml is already on crates.io.
set -euo pipefail

version="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
status="$(curl -s -o /dev/null -w '%{http_code}' --retry 3 -A "ffmpeg-sys-fframes-release" \
  "https://crates.io/api/v1/crates/ffmpeg-sys-fframes/$version")"
case "$status" in
  404) echo "$version is not published yet" ;;
  200) echo "::error::$version is already on crates.io, bump the version in Cargo.toml" && exit 1 ;;
  *) echo "::error::crates.io answered $status" && exit 1 ;;
esac
