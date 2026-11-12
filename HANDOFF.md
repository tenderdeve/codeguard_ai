# CodeGuard — machine handoff (2026-11-12)

Read this first on a new machine. It carries the context that previously lived only in local
Claude memory. Step-by-step desk bring-up is in `desk/SETUP.md`; benchmark results in
`benchmarks/BENCHMARKS.md`; open items in `benchmarks/REMAINING-AND-FIXES.md`.

## What CodeGuard is now
A **proof-backed AI audit desk**: rule = "no proof, no critical". Agents audit Solidity, and a
finding only counts as Critical/High once a Foundry PoC reproduces it and passes.

- **Desk** = OpenCompany (`github.com/tinyhumansai/opencompany`, separate repo). Desk config
  snapshot lives in THIS repo at `desk/codeguard_audit/` → copy to `opencompany/companies/codeguard_audit/`.
- **Brain** = all ACP → local Claude Code on the operator's Claude plan ($0 per token). Lead =
  Opus (`claude-opus-5-5`, harness `lead`); workers Opus/Sonnet. No OpenRouter key needed any more
  (under the old hybrid, OpenCompany's built_in group chat bypassed the ACP workers, so the
  Claude seats never actually ran).
- **Orchestration** = hive harness (`hive serve-mcp` on :8930, playbook `desk/hive/desk-review.toml`).
  The lead starts a blind 4-facet review run, checks in on later turns, and treats every ledger
  entry as a candidate to prove on the bridge. Review-only for now; a prover seat waits on
  `hive serve-mcp --var-file`. Setup: `desk/SETUP.md` §2b.
- **Tools** = MCP bridge `backend/mcp_bridge/server.py` (stdlib python3, shells to Foundry).
  8 tools incl. `list_contracts`, `read_file`, `create_proof_of_code_and_test`, `verify_finding`,
  `match_historical_exploits`, `generate_report`.
- Old V2 scan pipeline (FastAPI + scan pods) is **parked, not deleted**.

## Results so far
- **Aave V3 vs OpenZeppelin audit**: 8 findings, 8 proven; caught both OZ Criticals + 5 OZ missed.
  Same pipeline on gpt-4o-mini: 0 proven. Model quality is decisive.
- **Blind Resupply ($9.6M hack)**: found + proved the real bug cold. `verify_finding` then wrongly
  refuted it → fixed: verifier re-runs the proof, and a passing proof can't be downgraded by
  argument alone (`_adjudicate` → `PROVEN_SEVERITY_HELD | CONTESTED_NEEDS_HUMAN | REVIEW_GOVERNS`).
  Re-run: 3 proofs pass, 6× PROVEN_SEVERITY_HELD, 0 silent drops.
- **Precedent corpus**: 878 DeFiHackLabs incidents in Mongo + Qdrant, local fastembed embeddings.

## Why the bigger machine matters
Old box (8GB) could run only ONE ACP seat at a time — every seat is its own Claude Code process and
2+ OOM'd. So "lead + reviewer + verifier concurrently" never ran, and Docker (Qdrant/Mongo) had to
be off during audits. With 24GB the goal is the **full run**: all seats concurrent + precedent
corpus up at the same time.

## Bring-up order
1. Clone `codeguard-ai` (branch `feat/audit-desk-proof-verifier`) and `opencompany`
   (`git submodule update --init --recursive`). Copy `desk/codeguard_audit/` into opencompany.
2. Install: Foundry, Rust (stable via rustup is fine), pnpm, uv, Docker, Claude Code (logged in).
3. Copy secrets manually (NOT in git): `backend/.env` (CLAIM_SECRET,
   `EMBEDDING_PROVIDER=local`, `CANONICALIZE_PROVIDER=openrouter`). Pick a new local bearer for the bridge.
4. Docker stack (backend-dev, Mongo, Qdrant) → precedent endpoint `POST /internal/precedents/match`.
   Corpus must be re-ingested on a new machine (DB doesn't travel) — see "Precedent corpus" below.
5. MCP bridge on :8900 with `AUDIT_MCP_ROOT=<target repo>` → `claude mcp add --scope user ...`.
   Hive serve on :8930 (`bash desk/start-hive-serve.sh`, token `HIVE_SERVE_TOKEN` in the desk
   env file; workspaces only under the sanitized `~/Work/hive-targets`) → register it for the
   lead (`desk/SETUP.md` §2b). Both before the app. Hive seats can read any file not on the
   playbook's deny list; never put held-out material under `~/Work/hive-targets`.
6. OpenCompany desktop app with `OPENCOMPANY_DATA_DIR` set (see `desk/SETUP.md` §3), fresh data
   dir after a manifest change; seed `mcp/codeguard/auth` and `mcp/hive/auth`.
7. Dispatch via `POST /api/v1/company/chat`. Re-run every proof yourself with `forge test`.

## Gotchas (each cost hours before)
- **ACP local seats only work in the native desktop app** (`scripts/desktop-dev.sh`, feature
  `opencompany-core/acp`), not headless `serve`/dev-web.
- **Always set `OPENCOMPANY_DATA_DIR`** — without it the app boots a bare company → `No model is chosen ... 502`.
- **OpenCompany does NOT pass its MCP servers to the ACP Claude Code.** Register the bridge with
  `claude mcp add --scope user`. Agents read MCP config once at spawn → restart the desktop app after
  adding (don't kill the agent process; that breaks the ACP pipe).
- MCP auth secret inside OpenCompany must be JSON `{"kind":"bearer","token":"..."}`, not a raw string
  (wrong format = server loads but agents get no tools).
- **Bridge has one fixed `AUDIT_MCP_ROOT`** → restart it per audited repo.
- Build Rust with `CARGO_INCREMENTAL=0` (incremental cache grows 6-8GB per build). First Tauri build ~800 crates.
- Hive picks a seat model by substring of the ACP picker values (`opus[1m]`, `sonnet`, ...), so a
  full id like `claude-opus-5-5` as a hive `model` fails to start the seat; the playbook pins
  the lead through `env = { ANTHROPIC_MODEL = ... }` instead.
- Desktop host port is random per launch (`lsof -p <pid>`); local auth mode is "none".
- **Clean-run hygiene** between audits: archive `acp-session.json`, `events.jsonl`, `runs.jsonl`
  (`desk/SETUP.md` §5) or the lead carries memory of the previous target.
- **Benchmarks must be blind.** Never put the root cause in the task prompt (an earlier Balancer
  "win" was contaminated that way). Scope only, no hints.
- Resupply target: `git submodule update --init` + `npm install` before `forge build`.

## Precedent corpus (Docker)
- Embeddings: local fastembed `BAAI/bge-small-en-v1.5`, **384-dim** (`EMBEDDING_DIM` in
  `core/models/hack_incident.py` + `vector_store/qdrant.py`). Not compatible with old 1536-dim data.
- fastembed is installed only inside the running container → add to backend deps (open TODO) or
  `docker compose exec -u root backend-dev uv pip install --python /opt/venv/bin/python fastembed`.
- Ingest (run as non-root): `docker compose exec -T -e INGESTION_CACHE_DIR=/tmp/ingestion_cache -e FASTEMBED_CACHE_PATH=/tmp/fe_cache backend-dev /opt/venv/bin/python -m core.jobs.ingest_exploit_sources --once --source defi_hacklabs --full`
- Then bug-class re-embed (never run yet): `docker compose exec -T -e EMBEDDING_PROVIDER=local backend-dev /opt/venv/bin/python scripts/reembed_bugclass.py`

## Next steps (priority)
1. Full-desk Resupply re-run on 24GB: lead + reviewer + verifier concurrent, corpus up. Compare to baseline
   in `benchmarks/resupply-2025/rerun-fixed-verifier/` (2 High + 1 Med proven).
2. Run `reembed_bugclass.py`; check if precedents now match bug classes instead of generic oracle/flashloan hits.
3. Add `fastembed` to backend deps.
4. Shape B Milestone 1 (`benchmarks/shape-b-poc-plan.md`): ACP relay on localhost, re-run Resupply through it.
5. Bridge: make repo a per-call arg against an allowlist (one bridge, many audits).
6. Silo monorepo forge build-up (`benchmarks/forge-buildup-plan.md`).
7. Open PR `feat/audit-desk-proof-verifier` → `staging` (22 commits ahead, 0 behind).
