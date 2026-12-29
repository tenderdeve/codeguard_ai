#!/usr/bin/env bash
# Builds the desk image. DESK_APP is the desk app checkout; extra arguments go to docker.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
exec docker buildx build --load -t codeguard-desk:local -f "$root/deploy/Dockerfile" \
  --build-context app="${DESK_APP:-$root/../codeguard-desk-app}" "$@" "$root"
