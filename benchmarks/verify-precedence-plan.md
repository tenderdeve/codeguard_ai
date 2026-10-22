# Plan — proof > rebuttal (fix verify_finding over-refuting a proven finding)

Problem (blind Resupply run): the desk found + PROVED a real $9.6M bug, then
`verify_finding` REFUTED it on a counter-argument (not by breaking the proof),
and the lead deferred → "no Critical survived" (false negative).

Diagnosis: three surfaces shape the proof-vs-review decision; none enforces
precedence. The chokepoint is `tool_verify_finding` (server.py) — the one call
the lead makes for a verdict. Fix there (deterministic) + reinforce in prompts/TOMLs.

## Steps (ordered)
1. **Extract proof pass-detection** (server.py:316-325) into a shared
   `_evaluate_forge_output(result) -> (passed, tests_executed)` so the proof tool
   and verify_finding judge "passed" identically. Refactor only.
2. **verify_finding re-runs the proof itself** before reviewing (`forge test
   --match-path <proof>` → `_evaluate_forge_output`) = independent ground truth.
   Keep an optional `proof_passed` input as fallback. (+1 forge run per crit/high.)
3. **Rewrite `_VERIFY_SYSTEM`** (server.py:559-571): when the proof passed, tell the
   reviewer it's the strongest evidence and it may ONLY downgrade by invalidating the
   proof. Require a structured `proof_attack` {defect_class ∈
   TAUTOLOGICAL_ASSERTION|UNREALISTIC_SETUP|HARM_NOT_DEMONSTRATED|MOCK_OR_CHEATCODE_ARTIFACT|NONE,
   cited_evidence = quoted proof line}. A downgrade is valid only if defect_class≠NONE
   AND cited_evidence points at a concrete line; arguing-around → NONE → proof stands.
4. **Deterministic adjudication** → emit `final_disposition`:
   - proof_passed & (CONFIRMED | no valid proof_attack) → `PROVEN_SEVERITY_HELD`
     (severity_floor = claimed; review may only RAISE).
   - proof_passed & REFUTED/WEAK with valid cited proof_attack → `CONTESTED_NEEDS_HUMAN`
     (goes to operator, never silently dropped).
   - proof_passed == false → `REVIEW_GOVERNS` (review's verdict stands normally —
     preserves its value on unproven findings, incl. correcting false negatives).
   Fail-safe: unparseable verdict → treat proof as un-attacked → PROVEN_SEVERITY_HELD.
5. **Update the verify_finding tool description** (server.py:770-789) — re-runs proof,
   requires proof-attack to downgrade, returns `final_disposition` the caller must honor.
6. **Encode precedence in seat TOMLs**: lead_auditor (honor the disposition; never
   silently drop a proven finding; CONTESTED → operator); verifier (proof is strongest
   evidence; review downgrades only by invalidating the proof); reviewer (to challenge a
   proven finding, attack the proof's assertions/setup).

## MVP (smallest that fixes the observed bug)
Steps 3 + 4 (using an incoming `proof_passed` arg, skip the re-run) + the lead_auditor
precedence line. Full set adds Steps 1-2 (bridge re-runs proof = anti-regression anchor)
and 5-6.

## Risk: the opposite failure (over-trusting a bogus proof)
Mitigated: precedence granted ONLY when the bridge itself re-runs and sees a genuine pass
(Step 2); reviewer still structurally required to attack a passing proof (Step 3); a valid
proof_attack routes to CONTESTED_NEEDS_HUMAN, not auto-ship (Step 4). Residual: a subtly
tautological proof the reviewer misses ships at claimed severity — inherent limit (stdlib
bridge can't semantically validate a Solidity assertion); lean on the human for CONTESTED.

Files: backend/mcp_bridge/server.py; opencompany .../agents/{lead_auditor,verifier,reviewer}.toml
