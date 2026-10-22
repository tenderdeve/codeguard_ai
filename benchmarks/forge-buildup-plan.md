# Plan — Forge build-up (make monorepo targets provable) + precedent corpus up

## Problem (observed today)
Silo is a monorepo. `forge` builds ONLY from the repo root with a profile
(`core`/`vaults`/`core-with-test`/`vaults-with-tests`), and needs: foundry **0.3.0**
(repo-pinned; machine has 1.8.1), `yarn install` (node_modules missing), a cargo-built
`silo-foundry-utils` binary, `--ffi`, and root-level remappings. The MCP bridge keys
EVERYTHING off one `AUDIT_MCP_ROOT` (list_contracts + read_file + forge cwd + proof dir),
so when scoped to `silo-core`/`silo-vaults` forge sees no foundry.toml → "Nothing to compile",
and proofs land outside the profile's test path. Result both Silo runs: 0 proofs → detection-only.

## Workstream A — bridge monorepo-awareness (server.py)  [~1-2h, low risk, backward-compatible]
Decouple the single root into independent knobs (all default to today's behavior):
- `FORGE_CWD`            — dir forge runs in (default = AUDIT_MCP_ROOT). Set to monorepo root.
- `FORGE_BIN`           — forge binary path (default = `forge` on PATH). Lets us pin 0.3.0 WITHOUT a global downgrade.
- `FOUNDRY_PROFILE`     — passed as env to every forge call (build/test/proof/verify).
- `FORGE_EXTRA_ARGS`    — e.g. `--ffi` (split + appended to forge test/proof).
- `PROOF_DEST_DIR`      — where proofs are written, relative to FORGE_CWD (default = test/auditagent/proof-of-code). Point into the profile's test tree, e.g. `silo-core/test/auditagent/proof-of-code`.
- `LIST_SCOPE`          — subdir filter so list_contracts/read_file stay clean (e.g. `silo-core/contracts`) while forge sees the whole root.
Touch points: `_run` (cwd+env+bin), `tool_create_proof_of_code` (dest dir + profile + ffi),
`tool_verify_finding` re-run (same cwd/profile/ffi via `_evaluate_forge_output`), `list_contracts`/`read_file` (scope).

## Workstream B — Silo build bring-up (one-time, per machine)  [slow: yarn + cargo + solc; memory-heavy]
1. Install foundry **0.3.0** into an isolated dir → set `FORGE_BIN` to it (do NOT `foundryup -i 0.3.0` globally; 1.8.1 is used elsewhere).
2. `yarn install` at silo clone root (node_modules).   [background; large]
3. `cd gitmodules/silo-foundry-utils && cargo build --release && cp target/release/silo-foundry-utils ../../silo-foundry-utils`
4. Prove the env by hand: `FOUNDRY_PROFILE=core forge build` compiles; `FOUNDRY_PROFILE=core-test forge test --ffi` runs ≥1 real test.

## Workstream C — validation gate (before any desk re-run)
- A known repo test executes (NOT "Nothing to compile").
- A trivial auditagent proof, placed via the bridge in PROOF_DEST_DIR, PASSES (tests_executed:true).
Only then re-dispatch silo-core + silo-vaults blind — now WITH proofs — and re-grade (silo-vaults vs the 6 Mediums).

## Workstream D — precedent corpus up (was down all 3 runs today)
Bring Qdrant + backend up (memory permitting); verify `POST /internal/precedents/match` responds;
confirm the desk's `match_historical_exploits` returns leads instead of `Connection refused`.
Run order matters on 8GB: do B+D builds BEFORE launching the ACP app (don't compete for RAM mid-run).

## Decision needed
- FORGE_BIN isolation (recommended) vs global `foundryup -i 0.3.0` downgrade.
- 8GB memory: Qdrant (~500MB-1GB) + ACP seats compete — may need to run precedent corpus and ACP in separate passes.

## Acceptance
silo-vaults re-run produces ≥1 PROVEN finding with a passing PoC through the bridge, and the
verify-precedence disposition (PROVEN_SEVERITY_HELD / CONTESTED / REVIEW_GOVERNS) fires on it.
