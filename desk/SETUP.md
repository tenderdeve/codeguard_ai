# CodeGuard audit desk — bring-up on a fresh machine

The proof-backed audit desk = OpenCompany (agent harness) + the MCP bridge in this repo
(`backend/mcp_bridge/server.py`) + the hive harness (`hive serve-mcp`) + a target repo to
audit. Every seat runs on ACP (local Claude Code on the operator's Claude plan), so no
inference key is needed: the lead is Opus (`claude-opus-5-5`), workers are Opus/Sonnet.
OpenRouter is no longer used by the desk.

## 1. Clone
- This repo (`codeguard-ai`).
- OpenCompany framework (separate): `opencompany`. Put the desk config from
  `desk/codeguard_audit/` (snapshot in THIS repo) into `opencompany/companies/codeguard_audit/`.
- The audit target(s), e.g. `resupplyfi/resupply` (self-contained, forge builds),
  `code-423n4/2025-03-silo-finance` (monorepo — needs the forge build-up, see
  `benchmarks/forge-buildup-plan.md`).

## 2. MCP bridge (host-side, stdlib-only python3)
```
cd backend
AUDIT_MCP_ROOT=<path to target repo>  \
AUDIT_MCP_PORT=8900  AUDIT_MCP_BEARER=<local token>  \
PRECEDENT_SERVICE_URL=http://127.0.0.1:8000/internal/precedents/match  \
PRECEDENT_SERVICE_SECRET=<secret>  \
python3 -m mcp_bridge.server
```
Register it with the ACP Claude Code once (user scope):
```
claude mcp add --scope user --transport http codeguard http://127.0.0.1:8900/mcp \
  --header "Authorization: Bearer <local token>"
```

## 2b. Hive harness (`hive serve-mcp`, :8930)
The lead hands a blind multi-reviewer pass to the hive harness (`desk/hive/desk-review.toml`).
Seats write a candidate ledger and report; proofs stay on the CodeGuard bridge.

Seat scope is not a sandbox: seats get only `Read`/`Grep`/`Glob` plus the hive room (no
settings, no MCP of their own). Hive answers their permission prompts with its `workspace`
policy (only paths inside the run workspace), but Claude Code reads files without asking, so
those reads bypass it: seats can read any file your account can, except the playbook's deny
list (desk env file, `~/.claude*`, `~/.ssh`, `.env*`, hack-bench archive,
`~/Work/held-out-quarantine`, `~/Work/hive-runs`, `audit-report/`).

Workspaces must sit under `~/Work/hive-targets`, which holds **sanitized targets only**. Before a
run, copy the target there (e.g. `rsync -a --exclude .git --exclude audit-report
~/Work/targets/<name>/ ~/Work/hive-targets/<name>/`) and point the bridge's `AUDIT_MCP_ROOT` at
the same copy. Never put held-out material, prior reports or run outputs there.

Build hive-harness at the rev pinned in `desk/start-hive-serve.sh` (`03896a9`):
`cd ~/Work/hive-harness && git checkout 03896a9 && cargo build --release -p hive-cli`.

Token, once (appended to the desk env file, never printed), then start and smoke-test:
```
umask 077
printf 'export HIVE_SERVE_TOKEN=%s\n' "$(openssl rand -hex 32)" >> ~/Work/.codeguard-desk.env
chmod 600 ~/Work/.codeguard-desk.env

read_hive_token() { sed -n 's/^[[:space:]]*\(export[[:space:]]\{1,\}\)\{0,1\}HIVE_SERVE_TOKEN=//p' \
  ~/Work/.codeguard-desk.env | tail -n 1 | tr -d "\"'"; }
nohup bash desk/start-hive-serve.sh >/dev/null 2>&1 &
HIVE_SERVE_TOKEN="$(read_hive_token)" python3 desk/smoke_hive_mcp.py    # starts no run
```
`--live --workspace ~/Work/hive-targets/<toy>` starts one real run and cancels it (spawns seats).

Register it with Claude Code at user scope, same as the bridge (OpenCompany passes no MCP
servers to ACP seats). Every Claude Code session on this machine then sees the hive tools;
only the lead's card tells it to use them. The token is briefly on `claude`'s argv and is
stored in plaintext in `~/.claude.json`; never run `claude mcp get hive` / `claude mcp list`
where output is logged or shared.
```
( t="$(read_hive_token)" && claude mcp add --scope user --transport http hive \
    http://127.0.0.1:8930/mcp --header "Authorization: Bearer $t" )
```
Untested alternative: a project-scope `.mcp.json` in the lead's ACP working directory with
`"Authorization": "Bearer ${HIVE_SERVE_TOKEN}"`, scoping hive to the lead.

Seed the OpenCompany secret `mcp/hive/auth` once the app is up:
```
( t="$(read_hive_token)" && printf '{"token":"%s","authKind":"bearer"}' "$t" \
  | curl -s -X PUT http://127.0.0.1:<host-port>/api/v1/company/mcp/servers/hive \
      -H 'Content-Type: application/json' --data-binary @- -o /dev/null -w '%{http_code}\n' )
```

TODO: add a prover seat (bridge URL and bearer through `hive serve-mcp --var-file`); until
then desk hive runs are review-only.

## 3. OpenCompany desktop app (ACP seats)
```
cd opencompany
OPENCOMPANY_DATA_DIR="$PWD/target/dev-web/codeguard_audit" \
OPENCOMPANY_SKILL_LIBRARY="$PWD/companies" \
./scripts/desktop-dev.sh          # features auto-derived (opencompany-core/acp,...)
```
IMPORTANT: always set `OPENCOMPANY_DATA_DIR` to the configured company dir. Without it the app
boots a bare default company (no model) and every turn fails `No model is chosen ... HTTP 502`.

After changing `desk/codeguard_audit/` (this branch: lead moved to ACP Opus, `hive` MCP server
added), copy it into `opencompany/companies/codeguard_audit/`, rebuild the app, and start from
a fresh `OPENCOMPANY_DATA_DIR` so the stored company picks up the new manifest; then seed both
MCP secrets (`codeguard`, `hive`). Order: bridge and hive serve first, then the app (seats read
their MCP config once at spawn).

### Lead check-in pattern
The lead starts one hive run per target, replies with the `run_id` and ends its turn. Ask it
for progress in later messages; it checks `run_status` (and `run_events` sparingly) and, once
the run has stopped, reads `run_result`. Every hive ledger entry is a candidate: Crit/High only
after `create_proof_of_code_and_test` passes and `verify_finding` rules on it. `turn_timeout_secs`
is 1800 so one lead turn has room for that.

### Rollback
`git checkout feat/audit-desk-proof-verifier -- desk/codeguard_audit`, copy into opencompany,
fresh data dir, reseed the OpenRouter key. Stop hive: `kill "$(cat ~/Work/hive-serve.pid)"`;
unregister: `claude mcp remove --scope user hive`.

## 4. Dispatch an audit (neutral, blind)
```
curl -s -X POST http://127.0.0.1:<host-port>/api/v1/company/chat \
  -H 'Content-Type: application/json' \
  -d '{"text":"<neutral audit prompt, no hints>","chat":"audit","deliverable":"once"}'
```
Host port is random per launch (`lsof -p <opencompany-desktop pid>`); local auth is "none".

## 5. Clean run hygiene (avoid contamination)
Between runs, reset so the lead starts fresh:
- rename `target/dev-web/codeguard_audit/harness/codeguard-audit-desk/*/acp-session.json`
- archive `target/dev-web/codeguard_audit/companies/codeguard-audit-desk/events.jsonl` (+ `runs.jsonl`)
Verify the lead transcript shows the new target, 0 refs to prior targets.

## 6. Precedent corpus (optional; was down in the 2026-10-27 runs)
Runs in Docker (Qdrant + backend). Off = `match_historical_exploits` soft-fails (`Connection refused`).
Bring up in its own pass on low-RAM machines (competes with ACP seats).

## Status / plan
- Verifier-precedence fix: shipped in `backend/mcp_bridge/server.py` (proof > rebuttal).
- Next: Forge build-up for monorepo targets — `benchmarks/forge-buildup-plan.md`.
- Benchmarks + scorecards: `benchmarks/`.
