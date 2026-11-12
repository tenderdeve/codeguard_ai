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
The lead hands a blind multi-reviewer pass to the hive harness (playbook
`desk/hive/desk-review.toml`, cards in `desk/hive/cards/`). Seats write a candidate ledger and
report; proofs stay on the CodeGuard bridge.

What a seat can reach (be precise, it is not a sandbox):
- Tools: Claude Code built-ins `Read`, `Grep`, `Glob` only, plus the hive room. No Edit/Write/
  Bash, no MCP servers of their own (`strict-mcp-config`), no user/project settings
  (`settingSources = []`).
- Files: hive auto-approves permission prompts, so those three tools can read **any file the
  operator's account can read**, not just the workspace. The playbook passes inline settings
  (`claudeCode.options.settings.permissions.deny`) that block the desk env file,
  `~/.claude.json`, `~/.claude/**`, `~/.ssh/**`, `**/.env*`, the hack-bench archive, the
  held-out quarantine `~/Work/held-out-quarantine/**`, `~/Work/hive-runs/**` and `**/audit-report/**`. Claude Code applies
  `Read(...)` rules to Grep and Glob best-effort. There is no "workspace only" allow rule (deny
  beats allow, and the ACP permission mode is set by the adapter), so anything not on the deny
  list is readable.
- TODO: hive-harness is adding a generic seat permission policy (a `reject_outside_workspace`
  style setting). Switch `desk-review` to it once merged and keep the deny list as a backstop.

Workspace root: hive serve only accepts workspaces under `~/Work/hive-targets`, a directory
that holds **sanitized targets only**. Before a desk hive run, copy or export the target there
(e.g. `rsync -a --exclude .git --exclude audit-report ~/Work/targets/<name>/ ~/Work/hive-targets/<name>/`)
and point the bridge's `AUDIT_MCP_ROOT` at the same copy. Never put held-out material, prior
reports, hack write-ups or run outputs under `~/Work/hive-targets`. Create it once with
`mkdir -p ~/Work/hive-targets`.

Build hive-harness at the pinned rev (`HIVE_REV` in `desk/start-hive-serve.sh`, now
`2a836e9`): `cd ~/Work/hive-harness && git checkout 2a836e9 && cargo build --release -p hive-cli`.

Token, once (appended to the desk env file, never printed):
```
umask 077
printf 'export HIVE_SERVE_TOKEN=%s\n' "$(openssl rand -hex 32)" >> ~/Work/.codeguard-desk.env
chmod 600 ~/Work/.codeguard-desk.env
```
Start it. The script reads only the `HIVE_SERVE_TOKEN=` line (it does not source the env file),
refuses a missing/short token, a group/world-readable env file, a missing workspace root, a
second instance, or a hive binary whose `hive --version` rev is not `HIVE_REV`, and runs hive on
an allowlisted environment (PATH, HOME, USER, LOGNAME, TMPDIR, LANG, LC_ALL, SHELL,
CLAUDE_CONFIG_DIR, CLAUDE_CODE_EXECUTABLE + the token). Pid in `~/Work/hive-serve.pid`, log
`~/Work/hive-serve.log`, runs in `~/Work/hive-runs/desk`:
```
nohup bash desk/start-hive-serve.sh >/dev/null 2>&1 &
python3 desk/smoke_hive_mcp.py --env-file ~/Work/.codeguard-desk.env   # starts no run
```
`--live --workspace ~/Work/hive-targets/<toy>` starts one real run and cancels it (spawns seats).

To use the token in a shell below without sourcing the whole env file:
```
read_hive_token() { sed -n 's/^[[:space:]]*\(export[[:space:]]\{1,\}\)\{0,1\}HIVE_SERVE_TOKEN=//p' \
  ~/Work/.codeguard-desk.env | tail -n 1 | tr -d "\"'"; }
```

Register it with Claude Code. OpenCompany passes no MCP servers to ACP seats, so the lead gets
hive only from Claude Code's own MCP config. Two ways:
- **Preferred, scoped to the lead:** a project-scope `.mcp.json` in the lead's ACP working
  directory (`<workspace_root>/codeguard-audit-desk/lead_auditor/workspace`, per
  opencompany `local_agent.rs`; confirm with `lsof -a -d cwd -p <lead claude pid>`). Claude Code
  expands `${VAR}` in `.mcp.json` headers, so no token is written to disk; launch the desktop app
  with `HIVE_SERVE_TOKEN` exported (`HIVE_SERVE_TOKEN="$(read_hive_token)" ./scripts/desktop-dev.sh`)
  and approve the project server once (or `"enabledMcpjsonServers": ["hive"]` in that
  directory's `.claude/settings.local.json`):
  ```
  {"mcpServers": {"hive": {"type": "http", "url": "http://127.0.0.1:8930/mcp",
    "headers": {"Authorization": "Bearer ${HIVE_SERVE_TOKEN}"}}}}
  ```
  Not yet verified live with the desk; fall back to user scope if the lead does not list the
  hive tools.
- **User scope (same as the bridge):** every Claude Code session on this machine (worker seats,
  your own sessions) then sees the hive tools; only the lead's card tells it to use them.
  `claude mcp add` takes the header literally, so the token is briefly on `claude`'s argv and is
  stored in plaintext in `~/.claude.json`:
  ```
  ( t="$(read_hive_token)" && claude mcp add --scope user --transport http hive \
      http://127.0.0.1:8930/mcp --header "Authorization: Bearer $t" )
  ```
Never run `claude mcp get hive` / `claude mcp list` where output is logged or shared: they print
the header.

Seed the OpenCompany secret `mcp/hive/auth` once the app is up (body built by the shell builtin
`printf`, so the token is not on any argv):
```
( t="$(read_hive_token)" && printf '{"token":"%s","authKind":"bearer"}' "$t" \
  | curl -s -X PUT http://127.0.0.1:<host-port>/api/v1/company/mcp/servers/hive \
      -H 'Content-Type: application/json' --data-binary @- -o /dev/null -w '%{http_code}\n' )
```

TODO: once hive-harness ships `hive serve-mcp --var-file` (server-side secret vars), add a
prover seat to `desk-review` that reaches the CodeGuard bridge with its bearer from that
file. Until then desk hive runs are review-only.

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
`git checkout feat/audit-desk-proof-verifier -- desk/codeguard_audit` restores the hybrid lead
(built_in DeepSeek on OpenRouter; needs the OpenRouter key seeded again), copy it into
opencompany and use a fresh data dir. Stop this hive serve only, by its pid file:
`kill "$(cat ~/Work/hive-serve.pid)"` (one signal lets running seats close; a second kills
them), then `rm ~/Work/hive-serve.pid`. Remove the registration with
`claude mcp remove --scope user hive` or delete the lead workspace's `.mcp.json`.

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
