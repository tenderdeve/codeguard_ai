#!/usr/bin/env bash
# Starts the audit tools, the reviewer team and the desk. Exits when any of them stops.
set -euo pipefail
umask 077

: "${DESK_ADMIN_EMAIL:?set DESK_ADMIN_EMAIL to the address you will sign in with}"
: "${ANTHROPIC_API_KEY:?set ANTHROPIC_API_KEY to a key with a spend limit}"

export HOME=/data/home SVM_HOME=/home/desk/.svm DISABLE_AUTOUPDATER=1
export CODEGUARD_CONSOLE_DIR=/app/console CODEGUARD_SKILL_LIBRARY=/app/companies
export CODEGUARD_AUDIT_HOME=/data AUDIT_MCP_ACTIVITY=/data/activity.jsonl
export CODEGUARD_AUTH_MODE=email CODEGUARD_ANALYTICS=off CODEGUARD_SENTRY=off

SECRETS="$HOME/.claude/desk"
mkdir -p "$SECRETS" /data/desk /data/targets /data/hive-runs

printf '%s' "$ANTHROPIC_API_KEY" >"$SECRETS/anthropic-key"
unset ANTHROPIC_API_KEY

secret() {
  [[ -s "$SECRETS/$1" ]] || node -e 'process.stdout.write(require("crypto").randomBytes(24).toString("hex"))' >"$SECRETS/$1"
  cat "$SECRETS/$1"
}
bridge_token="$(secret bridge-token)"
hive_token="$(secret hive-token)"

if [[ ! -s /data/current-target ]]; then
  cp -R /app/example /data/targets/example
  rm -rf /data/targets/example/test
  echo example >/data/current-target
fi

BRIDGE_TOKEN="$bridge_token" HIVE_TOKEN="$hive_token" python3 - <<'PY'
import json, os
from pathlib import Path

path = Path.home() / ".claude.json"
config = json.loads(path.read_text()) if path.exists() else {}
servers = config.setdefault("mcpServers", {})
for name, port, token in (("codeguard", 8900, "BRIDGE_TOKEN"), ("hive", 8930, "HIVE_TOKEN")):
    servers[name] = {
        "type": "http",
        "url": f"http://127.0.0.1:{port}/mcp",
        "headers": {"Authorization": f"Bearer {os.environ[token]}"},
    }
path.write_text(json.dumps(config))
PY

export CODEGUARD_ADMIN_EMAIL="$DESK_ADMIN_EMAIL" CODEGUARD_DATA_DIR=/data/desk
desk() {
  exec codeguard-desk serve --company /app/companies/codeguard_audit --home /data/desk --bind "$1"
}

if [[ ! -e "$SECRETS/admin-ready" ]]; then
  (desk 127.0.0.1:8081) &
  setup=$!
  for _ in $(seq 60); do
    curl -fsS http://127.0.0.1:8081/healthz >/dev/null 2>&1 && break
    sleep 1
  done
  kill "$setup"
  wait "$setup" || true
  if [[ -n "${DESK_ADMIN_PASSWORD:-}" ]]; then
    printf '%s' "$DESK_ADMIN_PASSWORD" >"$SECRETS/admin-password"
  fi
  secret admin-password | codeguard-desk issue-password --home /data/desk \
    --company codeguard-audit-desk --email "$DESK_ADMIN_EMAIL" --no-change-required
  touch "$SECRETS/admin-ready"
fi
unset DESK_ADMIN_PASSWORD

(
  cd /app
  while :; do
    AUDIT_MCP_ROOT="/data/targets/$(</data/current-target)" AUDIT_MCP_BEARER="$bridge_token" \
      python3 -m mcp_bridge.server || true
    sleep 1
  done
) &

HIVE_SERVE_TOKEN="$hive_token" hive serve-mcp --playbooks /app/hive \
  --workspace-root /data/targets --out /data/hive-runs \
  --max-concurrent 1 --bind 127.0.0.1 --port 8930 &

(desk 0.0.0.0:8080) &

wait -n
echo "codeguard: a desk process stopped, shutting down" >&2
exit 1
