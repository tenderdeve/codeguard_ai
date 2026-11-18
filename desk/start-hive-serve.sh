#!/usr/bin/env bash
# Starts `hive serve-mcp` for the audit desk on 127.0.0.1:8930. See desk/SETUP.md.
set -euo pipefail
{ set +x; } 2>/dev/null
umask 077

HIVE_REV="6b8a462"
HIVE_BIN="${HIVE_BIN:-$HOME/Work/hive-harness/target/release/hive}"
DESK_ENV_FILE="${DESK_ENV_FILE:-$HOME/Work/.codeguard-desk.env}"
HIVE_WORKSPACE_ROOT="${HIVE_WORKSPACE_ROOT:-$HOME/Work/hive-targets}"
PID_FILE="$HOME/Work/hive-serve.pid"
ENV_ALLOW=(PATH HOME USER LOGNAME TMPDIR LANG LC_ALL SHELL CLAUDE_CONFIG_DIR CLAUDE_CODE_EXECUTABLE)
PLAYBOOKS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/hive"

die() {
  echo "start-hive-serve: $*" >&2
  exit 1
}

[[ -f "$DESK_ENV_FILE" ]] || die "env file $DESK_ENV_FILE not found"
perms="$(stat -f '%Lp' "$DESK_ENV_FILE")" || die "cannot stat $DESK_ENV_FILE"
[[ "${perms: -2}" == "00" ]] || die "$DESK_ENV_FILE is readable by group/others (mode $perms); chmod 600 it"

token="$(sed -n 's/^[[:space:]]*\(export[[:space:]]\{1,\}\)\{0,1\}HIVE_SERVE_TOKEN=//p' "$DESK_ENV_FILE" | tail -n 1 | tr -d "\"'")" \
  || die "cannot read HIVE_SERVE_TOKEN from $DESK_ENV_FILE"
(( ${#token} >= 16 )) || die "HIVE_SERVE_TOKEN in $DESK_ENV_FILE is missing or shorter than 16 characters"

version="$("$HIVE_BIN" --version 2>/dev/null)" || die "'$HIVE_BIN --version' failed"
[[ "$version" == *"($HIVE_REV"* && "$version" != *-dirty* ]] \
  || die "hive binary is '$version'; expected a clean build of rev $HIVE_REV"
[[ -d "$HIVE_WORKSPACE_ROOT" ]] || die "workspace root $HIVE_WORKSPACE_ROOT not found (desk/SETUP.md)"

if [[ -f "$PID_FILE" ]] && kill -0 "$(<"$PID_FILE")" 2>/dev/null; then
  die "hive serve already running (pid $(<"$PID_FILE"))"
fi
echo "$$" >"$PID_FILE"
mkdir -p "$HOME/Work/hive-runs/desk"

while IFS= read -r name; do
  [[ " ${ENV_ALLOW[*]} " == *" $name "* ]] || export -n "${name?}"
done < <(compgen -e)
export HIVE_SERVE_TOKEN="$token"
unset token

exec "$HIVE_BIN" serve-mcp \
  --playbooks "$PLAYBOOKS" \
  --workspace-root "$HIVE_WORKSPACE_ROOT" \
  --out "$HOME/Work/hive-runs/desk" \
  --max-concurrent 1 \
  --bind 127.0.0.1 \
  --port 8930 \
  >>"$HOME/Work/hive-serve.log" 2>&1
