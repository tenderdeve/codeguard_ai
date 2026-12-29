#!/bin/sh
# Build and open the Codeguard desk app. Usage: scripts/codeguard.sh build|open
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP="$ROOT/crates/opencompany-app/target/debug/bundle/macos/Codeguard.app"
case "${1:-open}" in
build)
  FEATURES="opencompany-core/acp,opencompany-core/composio"
  (cd "$ROOT/frontend" && VITE_SENTRY_DSN=off npx vite build)
  cd "$ROOT/crates/opencompany-app"
  CARGO_INCREMENTAL=0 cargo tauri build --debug --bundles app --features "$FEATURES"
  ;;
open)
  export OPENCOMPANY_DATA_DIR="${CODEGUARD_DATA_DIR:-$HOME/Work/codeguard-desk-data}"
  export OPENCOMPANY_SKILL_LIBRARY="$ROOT/companies"
  export OPENCOMPANY_ANALYTICS=off OPENCOMPANY_SENTRY=off
  unset TINYHUMANS_API_KEY TINYHUMANS_API_URL TINYHUMANS_TOKEN_FILE OPENCOMPANY_INFERENCE_URL OPENCOMPANY_INFERENCE_KEY OPENCOMPANY_JEV_URL OPENROUTER_API_KEY OPENAI_API_KEY ANTHROPIC_API_KEY
  mkdir -p "$OPENCOMPANY_DATA_DIR"
  exec "$APP/Contents/MacOS/Codeguard"
  ;;
*) echo "usage: $0 build|open" >&2; exit 2 ;;
esac
