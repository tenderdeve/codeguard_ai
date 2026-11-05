#!/usr/bin/env bash
# Starts `hive serve-mcp` for the audit desk on 127.0.0.1:8930.
# The bearer token comes from HIVE_SERVE_TOKEN in the desk env file and is
# handed to hive through the environment only. See desk/SETUP.md.
set -euo pipefail

HIVE_REV="${HIVE_REV:-2a836e9}"
HIVE_BIN="${HIVE_BIN:-/Users/you/Work/hive-harness/target/release/hive}"
DESK_ENV_FILE="${DESK_ENV_FILE:-/Users/you/Work/.codeguard-desk.env}"
HIVE_WORKSPACE_ROOT="${HIVE_WORKSPACE_ROOT:-/Users/you/Work/targets}"
HIVE_OUT="${HIVE_OUT:-/Users/you/Work/hive-runs/desk}"
HIVE_PORT="${HIVE_PORT:-8930}"
HIVE_SERVE_LOG="${HIVE_SERVE_LOG:-/Users/you/Work/hive-serve.log}"

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLAYBOOKS="$REPO/desk/hive"

die() {
  echo "start-hive-serve: $*" >&2
  exit 1
}

[[ -f "$DESK_ENV_FILE" ]] || die "env file $DESK_ENV_FILE not found"
perms="$(stat -f '%Lp' "$DESK_ENV_FILE" 2>/dev/null || stat -c '%a' "$DESK_ENV_FILE")"
[[ "${perms: -2}" == "00" ]] || die "env file $DESK_ENV_FILE is readable by group/others (mode $perms); chmod 600 it"

token="$(
  set +x
  unset HIVE_SERVE_TOKEN
  # shellcheck disable=SC1090
  . "$DESK_ENV_FILE" >/dev/null 2>&1
  printf '%s' "${HIVE_SERVE_TOKEN:-}"
)"
[[ -n "$token" ]] || die "HIVE_SERVE_TOKEN is not set in $DESK_ENV_FILE"
(( ${#token} >= 16 )) || die "HIVE_SERVE_TOKEN in $DESK_ENV_FILE is shorter than 16 characters"

[[ -x "$HIVE_BIN" ]] || die "hive binary $HIVE_BIN not found or not executable"
version="$("$HIVE_BIN" --version)"
rev="${version##*(}"
rev="${rev%)}"
[[ "$rev" == "$HIVE_REV"* && "$rev" != *-dirty ]] \
  || die "hive binary is '$version'; expected a clean build of rev $HIVE_REV"

[[ -d "$PLAYBOOKS" ]] || die "playbook dir $PLAYBOOKS not found"
[[ -d "$HIVE_WORKSPACE_ROOT" ]] || die "workspace root $HIVE_WORKSPACE_ROOT not found"
mkdir -p "$HIVE_OUT"

unset AUDIT_MCP_BEARER PRECEDENT_SERVICE_SECRET OPENROUTER_API_KEY ANTHROPIC_MODEL
export HIVE_SERVE_TOKEN="$token"
unset token

echo "start-hive-serve: hive $rev on 127.0.0.1:$HIVE_PORT, playbooks $PLAYBOOKS, log $HIVE_SERVE_LOG"
exec "$HIVE_BIN" serve-mcp \
  --playbooks "$PLAYBOOKS" \
  --workspace-root "$HIVE_WORKSPACE_ROOT" \
  --out "$HIVE_OUT" \
  --max-concurrent 1 \
  --bind 127.0.0.1 \
  --port "$HIVE_PORT" \
  >>"$HIVE_SERVE_LOG" 2>&1
