# CodeGuard audit desk — bring-up on a fresh machine

The proof-backed audit desk = OpenCompany (agent harness) + the MCP bridge in this repo
(`backend/mcp_bridge/server.py`) + a target repo to audit. Runs $0 API when seats use ACP
(local Claude Code on the operator's Claude plan).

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

## 3. OpenCompany desktop app (ACP seats)
```
cd opencompany
OPENCOMPANY_DATA_DIR="$PWD/target/dev-web/codeguard_audit" \
OPENCOMPANY_SKILL_LIBRARY="$PWD/companies" \
./scripts/desktop-dev.sh          # features auto-derived (opencompany-core/acp,...)
```
IMPORTANT: always set `OPENCOMPANY_DATA_DIR` to the configured company dir. Without it the app
boots a bare default company (no model) and every turn fails `No model is chosen ... HTTP 502`.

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
