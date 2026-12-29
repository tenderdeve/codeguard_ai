#!/usr/bin/env bash
# Points the desk at new code to audit. Usage: codeguard-target <git-url|name>
set -euo pipefail
source="${1:?usage: codeguard-target <git-url|name>}"
name="$(basename "$source" .git)"
[[ "$name" =~ ^[A-Za-z0-9._-]+$ && "$name" != .* ]] || { echo "bad target name: $name" >&2; exit 2; }
target="/data/targets/$name"

if [[ ! -d "$target" ]]; then
  [[ "$source" == https://* ]] || { echo "no target '$name'; give an https:// git address" >&2; exit 2; }
  GIT_TERMINAL_PROMPT=0 git clone --quiet --depth 1 --recurse-submodules --shallow-submodules -- "$source" "$target"
  rm -rf "$target/.git"
fi

echo "$name" >/data/current-target
pkill -f 'mcp_bridge[.]server' || true
for _ in $(seq 20); do
  sleep 0.5
  curl -s -o /dev/null http://127.0.0.1:8900/ && break
done
printf '{"at":%s000,"target":"%s","tool":"audit","status":"started"}\n' "$(date +%s)" "$name" >>/data/activity.jsonl
echo "auditing $target"
