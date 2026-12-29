#!/bin/sh
# Build and open the Codeguard desk app. Usage: scripts/codeguard.sh build|open
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP="$ROOT/crates/codeguard-app/target/debug/bundle/macos/Codeguard.app"
case "${1:-open}" in
build)
  git -C "$ROOT/vendor/openhuman" checkout -q -- crates/openhuman-tinyhumans/src/backend/url.rs
  git -C "$ROOT/vendor/openhuman" apply "$ROOT/patches/openhuman-hosted-off.patch"
  FEATURES="codeguard-core/acp,codeguard-core/composio"
  (cd "$ROOT/frontend" && VITE_SENTRY_DSN=off npx vite build)
  cd "$ROOT/crates/codeguard-app"
  CARGO_INCREMENTAL=0 cargo tauri build --debug --bundles app --features "$FEATURES"
  ;;
open)
  export CODEGUARD_DATA_DIR="${CODEGUARD_DATA_DIR:-$HOME/Work/codeguard-desk-data}"
  export CODEGUARD_SKILL_LIBRARY="$ROOT/companies"
  export CODEGUARD_ANALYTICS=off CODEGUARD_SENTRY=off
  unset TINYHUMANS_API_KEY TINYHUMANS_API_URL TINYHUMANS_TOKEN_FILE CODEGUARD_INFERENCE_URL CODEGUARD_INFERENCE_KEY CODEGUARD_JEV_URL OPENROUTER_API_KEY OPENAI_API_KEY ANTHROPIC_API_KEY
  mkdir -p "$CODEGUARD_DATA_DIR"
  exec "$APP/Contents/MacOS/Codeguard"
  ;;
*) echo "usage: $0 build|open" >&2; exit 2 ;;
esac
