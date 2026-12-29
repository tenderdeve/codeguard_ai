#!/usr/bin/env bash
# Builds the desk image. Extra arguments go to docker.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
git -C "$root" submodule update --init --recursive --depth 1 --jobs 8
git -C "$root/app/vendor/openhuman" checkout -q -- crates/openhuman-tinyhumans/src/backend/url.rs
exec docker buildx build --load -t codeguard-desk:local -f "$root/deploy/Dockerfile" "$@" "$root"
