# CodeGuard desk — remaining gaps + the fixes (2026-10-26)

Two real gaps after the Aave/OZ benchmark, with the fixes built this session.

## Gap 1 — single agent did everything, no independent review

**Root cause (verified in the ACP transcript):** the lead_auditor seat reported
`create_workflow` / `run_workflow` / `hivemind_send_agent` **not on its belt** —
OpenCompany's internal delegation tools aren't exposed to an ACP-spawned Claude
Code. So reviewer / verifier / precedent_analyst never engaged; proofs were
verified only by the Foundry test runner, on one auditor's word.

### Fix A — `verify_finding` MCP tool  (DONE, code-complete)
An adversarial independent-review step **inside our own bridge**, so it needs no
OpenCompany delegation tools and no extra seat process.

- `backend/mcp_bridge/server.py` → new tool `verify_finding(finding_title,
  finding_description, proof_file, severity)`.
- It shells to **headless `claude -p --model opus --output-format json`** — a
  *fresh* process = fresh context = genuinely independent, same model, and still
  **$0** (runs on the Claude plan, no API key in the bridge).
- The reviewer is handed the finding + the full proof and told to BREAK it:
  tautology? harness artifact? local-only? severity hold? → strict-JSON verdict
  `CONFIRMED | WEAK | REFUTED` + severity opinion + concrete weaknesses.
- Desk instruction to add: *call `verify_finding` on every critical/high before
  finalizing; drop/downgrade anything that comes back WEAK or REFUTED.*
- **Not yet run live** — a `claude -p` spawn needs memory headroom (this 8 GB box
  was at ~66 MB free). Run it once the stack is light.

### Fix B — real OpenCompany group-chat delegation  (SPEC, for a bigger machine)
True hivemind: lead delegates to concurrent seats via OpenCompany's own
round-robin (`round_width = 3`, members already declared in `company.toml`).

- Each ACP seat spawns its own Claude Code process → N seats = N Opus processes.
  8 GB OOMs on 2+. Needs **16 GB+ / cloud**.
- Blocker to resolve there: expose the delegation tools (`hivemind_send_agent`
  et al.) to ACP seats, or drive the round-robin from the host so the lead's
  findings are routed to `reviewer`/`verifier` without the lead needing those
  tools on its own belt. (Our `verify_finding` tool is the stopgap that gives the
  review value without this.)
- Load division: give each junior seat a disjoint file set; senior seats review
  + prove. This is horizontal fan-out across the 36 files.

## Gap 2 — precedent report "didn't come up nicely"

**Root cause:** retrieval embedded **raw contract code** and searched the `code`
vector. A clean target library shares no syntax with a hacked PoC, so every Aave
lookup returned out-of-scope flash-loan/oracle incidents at 0.67–0.74. The corpus
is *incident-shaped*; matching needs to be *bug-class-shaped*.

### Fix — re-embed on bug class  (DONE, code-complete; RUN pending)
- `precedent_point.build_bugclass_text(hack)` — composes the bug's essence:
  one-liner + vuln classes + primitives + root cause + violated invariants.
- `precedent_retrieval.retrieve_precedents_for_hypothesis(hypothesis, …)` — embeds
  a plain-language bug hypothesis and kNN-searches the **`summary`** vector, now
  repurposed to hold the bug-class embedding.
- Endpoint `/internal/precedents/match` + `PrecedentMatchRequest` accept
  `hypothesis`; it routes to the bug-class path, else falls back to code.
- Bridge `match_historical_exploits` gains a **`hypothesis`** arg (preferred).
  Desk usage: pass the suspected bug in words, e.g. *"liquidation fee charged on
  base collateral not the bonus — accounting error"*.
- `backend/scripts/reembed_bugclass.py` — rebuilds the `summary` vector for all
  878 rows from existing Mongo fields. **Local fastembed, no LLM, no API cost.**
  **RUN pending:** needs Mongo up + Qdrant + memory. Command:
  `docker compose exec -T -e EMBEDDING_PROVIDER=local backend-dev \
     /opt/venv/bin/python scripts/reembed_bugclass.py`

## To actually exercise both fixes (needs the stack back, memory-light)
1. Restart Mongo (OOM-killed): `mongod --dbpath /opt/homebrew/var/mongodb --wiredTigerCacheSizeGB 0.25 --bind_ip 0.0.0.0 --logpath /tmp/mongod.log`
2. Bring up backend-dev + qdrant.
3. Run `reembed_bugclass.py` → bug-class vectors live.
4. Rebuild the bridge (new tools) and run a short audit that calls
   `match_historical_exploits(hypothesis=…)` and `verify_finding(...)`.

All code is on `feat/historical-exploit-agent-v2`, lint-clean, bridge loads 8 tools.
