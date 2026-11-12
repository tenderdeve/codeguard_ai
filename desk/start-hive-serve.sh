#!/usr/bin/env bash
# Starts `hive serve-mcp` for the audit desk on 127.0.0.1:8930.
# Reads only the HIVE_SERVE_TOKEN= line of the desk env file and hands the token
# to hive through an allowlisted environment, never argv. See desk/SETUP.md.
set -euo pipefail
{ set +x; } 2>/dev/null
umask 077

HIVE_REV="${HIVE_REV:-2a836e9}"
HIVE_BIN="${HIVE_BIN:-/Users/you/Work/hive-harness/target/release/hive}"
DESK_ENV_FILE="${DESK_ENV_FILE:-/Users/you/Work/.codeguard-desk.env}"
HIVE_WORKSPACE_ROOT="${HIVE_WORKSPACE_ROOT:-/Users/you/Work/hive-targets}"
HIVE_OUT="${HIVE_OUT:-/Users/you/Work/hive-runs/desk}"
HIVE_PORT="${HIVE_PORT:-8930}"
HIVE_SERVE_LOG="${HIVE_SERVE_LOG:-/Users/you/Work/hive-serve.log}"
HIVE_SERVE_PID="${HIVE_SERVE_PID:-/Users/you/Work/hive-serve.pid}"
ENV_ALLOW=(PATH HOME USER LOGNAME TMPDIR LANG LC_ALL SHELL CLAUDE_CONFIG_DIR CLAUDE_CODE_EXECUTABLE)

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLAYBOOKS="$REPO/desk/hive"

die() {
  echo "start-hive-serve: $*" >&2
  exit 1
}

read_token() {
  local line value=""
  while IFS= read -r line || [[ -n "$line" ]]; do
    line="${line#"${line%%[![:space:]]*}"}"
    line="${line#export }"
    line="${line#"${line%%[![:space:]]*}"}"
    if [[ "$line" == HIVE_SERVE_TOKEN=* ]]; then
      value="${line#HIVE_SERVE_TOKEN=}"
      value="${value%"${value##*[![:space:]]}"}"
      value="${value#[\"\']}"
      value="${value%[\"\']}"
    fi
  done <"$1"
  printf '%s' "$value"
}

[[ -f "$DESK_ENV_FILE" ]] || die "env file $DESK_ENV_FILE not found"
perms="$(stat -f '%Lp' "$DESK_ENV_FILE" 2>/dev/null || stat -c '%a' "$DESK_ENV_FILE")" \
  || die "cannot stat $DESK_ENV_FILE"
[[ "${perms: -2}" == "00" ]] || die "env file $DESK_ENV_FILE is readable by group/others (mode $perms); chmod 600 it"

token="$(read_token "$DESK_ENV_FILE")" || die "cannot read HIVE_SERVE_TOKEN from $DESK_ENV_FILE"
[[ -n "$token" ]] || die "HIVE_SERVE_TOKEN is not set in $DESK_ENV_FILE"
(( ${#token} >= 16 )) || die "HIVE_SERVE_TOKEN in $DESK_ENV_FILE is shorter than 16 characters"

[[ -x "$HIVE_BIN" ]] || die "hive binary $HIVE_BIN not found or not executable"
version="$("$HIVE_BIN" --version 2>/dev/null)" || die "'$HIVE_BIN --version' failed"
rev="${version##*(}"
rev="${rev%)}"
[[ "$rev" == "$HIVE_REV"* && "$rev" != *-dirty ]] \
  || die "hive binary is '$version'; expected a clean build of rev $HIVE_REV"

[[ -d "$PLAYBOOKS" ]] || die "playbook dir $PLAYBOOKS not found"
[[ -d "$HIVE_WORKSPACE_ROOT" ]] \
  || die "workspace root $HIVE_WORKSPACE_ROOT not found; create it and copy a sanitized target in (desk/SETUP.md)"
mkdir -p "$HIVE_OUT" || die "cannot create $HIVE_OUT"

if [[ -f "$HIVE_SERVE_PID" ]]; then
  old_pid="$(<"$HIVE_SERVE_PID")"
  if [[ "$old_pid" =~ ^[0-9]+$ ]] && kill -0 "$old_pid" 2>/dev/null; then
    die "hive serve already running (pid $old_pid, $HIVE_SERVE_PID)"
  fi
fi
echo "$$" >"$HIVE_SERVE_PID" || die "cannot write $HIVE_SERVE_PID"

echo "start-hive-serve: hive $rev on 127.0.0.1:$HIVE_PORT (pid $$ in $HIVE_SERVE_PID), log $HIVE_SERVE_LOG"

while IFS= read -r name; do
  allowed=0
  for keep in "${ENV_ALLOW[@]}"; do
    [[ "$name" == "$keep" ]] && allowed=1 && break
  done
  # shellcheck disable=SC2163
  (( allowed )) || export -n "$name" 2>/dev/null || true
done < <(compgen -e)
export HIVE_SERVE_TOKEN="$token"
unset token

exec "$HIVE_BIN" serve-mcp \
  --playbooks "$PLAYBOOKS" \
  --workspace-root "$HIVE_WORKSPACE_ROOT" \
  --out "$HIVE_OUT" \
  --max-concurrent 1 \
  --bind 127.0.0.1 \
  --port "$HIVE_PORT" \
  >>"$HIVE_SERVE_LOG" 2>&1
