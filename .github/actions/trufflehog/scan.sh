#!/usr/bin/env bash
# Scans commits introduced by a PR for secrets using TruffleHog.
# Expects BASE_SHA env var set to the PR base branch HEAD SHA.
set -euo pipefail

RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
CYAN='\033[0;36m'; BOLD='\033[1m'; DIM='\033[2m'; NC='\033[0m'

REPO_ROOT=$(git rev-parse --show-toplevel)

echo -e "\n${CYAN}🔒 ${BOLD}Secret Detection${NC}  ${DIM}(TruffleHog · PR scan)${NC}\n" >&2

EXCLUDE_FILE=$(mktemp)
echo "\.git" > "$EXCLUDE_FILE"
[[ -f "$REPO_ROOT/.trufflehogignore" ]] && cat "$REPO_ROOT/.trufflehogignore" >> "$EXCLUDE_FILE"
trap 'rm -f "$EXCLUDE_FILE"' EXIT

EXTRA_FLAGS=(--exclude-paths "$EXCLUDE_FILE")
[[ -f "$REPO_ROOT/.trufflehog.yaml" ]] && EXTRA_FLAGS+=(--config "$REPO_ROOT/.trufflehog.yaml")

echo -e "  ${DIM}Scanning all files in branch…${NC}" >&2

FINDINGS=$(trufflehog filesystem . \
  --no-update \
  --no-verification \
  --json \
  "${EXTRA_FLAGS[@]+"${EXTRA_FLAGS[@]}"}" 2>/dev/null \
  | jq -c 'select(.DetectorName != null)' 2>/dev/null || true)

if [[ -z "$FINDINGS" ]]; then
  echo -e "  ${GREEN}✔${NC}  ${GREEN}${BOLD}No secrets detected${NC} — all clear!\n" >&2
  exit 0
fi

COUNT=$(echo "$FINDINGS" | jq -s 'length')
echo -e "  ${RED}✖${NC}  ${RED}${BOLD}${COUNT} secret(s) detected${NC}\n" >&2
echo -e "${RED}┌──────────────────────────────────────────────────────┐${NC}" >&2
echo -e "${RED}│              PR BLOCKED — SECRETS FOUND              │${NC}" >&2
echo -e "${RED}└──────────────────────────────────────────────────────┘${NC}\n" >&2

while IFS= read -r finding; do
  TYPE=$(echo "$finding" | jq -r '.DetectorName')
  RAW=$(echo "$finding"  | jq -r '(.Raw // "")[0:50]')
  FILE=$(echo "$finding" | jq -r '.SourceMetadata.Data.Filesystem.file // "?"')
  LINE=$(echo "$finding" | jq -r '.SourceMetadata.Data.Filesystem.line // "?"')

  echo -e "  ${RED}▸${NC} ${BOLD}${TYPE}${NC}" >&2
  echo -e "    ${DIM}File  :${NC} ${FILE}${DIM} (line ${LINE})${NC}" >&2
  echo -e "    ${DIM}Secret:${NC} ${YELLOW}${RAW:0:6}...${RAW: -4}${NC}\n" >&2
done <<< "$FINDINGS"

echo -e "  ${YELLOW}⚠${NC}  ${BOLD}What to do:${NC}" >&2
echo -e "      1. Remove the secret and rewrite the commit (git rebase -i)" >&2
echo -e "      2. Use env vars or a secrets manager instead" >&2
echo -e "      3. False positive? Add ${YELLOW}trufflehog:ignore${NC} as a comment on that line" >&2
echo -e "         or add the path to ${YELLOW}.trufflehogignore${NC}" >&2
exit 1
