# Codeguard

A desk of AI agents that audits smart contracts. **No proof, no critical:** a finding is rated
Critical or High only after a Foundry test reproduces it and passes.

## What is in here

| Path | What it does |
|---|---|
| `app/` | The desk itself: the interface, the engine and the server that runs the agents |
| `deploy/` | One Docker image for the whole desk, and how to host it |
| `desk/` | The agents (lead, reviewer, verifier, precedent analyst), their scope and the review playbook |
| `backend/mcp_bridge/` | The tools the agents work with: read code, trace calls, build, prove, verify, write the report |
| `hive-harness/` | The engine that runs several agents as one team: blind review, debate, judging (Rust) |
| `benchmarks/hack-bench/` | Blind benchmark that scores the agents on code with known real bugs |
| `landing/` | The product page (`index.html`) and the runnable example it shows |

`hive-harness/` was built in its own repository and imported here with its history. The desk and
the benchmark still check for a build of that repository at `5dd2088`, which has the same source.

## Simulate an audit

Needs Python 3.12, [Foundry](https://getfoundry.sh) and Chrome. Uses no AI and takes seconds:

```bash
python3 desk/simulate_audit.py
```

It runs the real tools on a small lending pool: one real bug is proven and rated Critical, one
false claim fails its proof and stays an unproven lead, and a PDF report is written to
`simulated-audit/`. The findings are scripted, so this shows that the tools work, not how well the
agents find bugs. Add `--review` to have Claude review the proven finding.

## Run an audit

First-time setup is in [`desk/SETUP.md`](desk/SETUP.md). After that:

1. Copy the target to `~/Work/hive-targets/<name>`, without `.git` or earlier reports.
2. Start the tools:

   ```bash
   set -a; source ~/Work/.codeguard-desk.env; set +a
   cd backend && AUDIT_MCP_ROOT=~/Work/hive-targets/<name> python3 -m mcp_bridge.server
   ```

3. Start the reviewer team: `bash desk/start-hive-serve.sh`
4. Open the desk app: `app/scripts/codeguard.sh open` (`desk/SETUP.md` section 3). Tell the lead
   which target to audit and what is in scope.

The PDF report is written to `audit-report/` in the target, and the proofs to `test/auditagent/`.

## Tests

```bash
PYTHONPATH=backend uvx --from pytest pytest -q --noconftest backend/tests/mcp_bridge benchmarks/hack-bench/tests
cargo test --workspace --manifest-path hive-harness/Cargo.toml
```

## Limits

Codeguard misses real bugs. A clean report does not mean the code is safe, and it does not
replace a human audit. Scores and method: [`benchmarks/hack-bench`](benchmarks/hack-bench/README.md).

## Licence

`app/` is GPL-3.0; see [`app/NOTICE`](app/NOTICE).
