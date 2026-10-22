# CodeGuard audit-desk benchmarks

Proof-backed autonomous audits. The desk runs on **Opus over Claude Code (ACP)**
for $0 API (operator's Claude plan); the lead can run on a cheap built_in model
(deepseek-flash via OpenRouter) in the hybrid wiring. Tools via the MCP bridge:
read, `match_historical_exploits` (bug-class hypothesis), Foundry build/test,
`create_proof_of_code_and_test`, `verify_finding` (independent review),
`generate_report`.

| Target | Reference firm | Model | Mode | Result | Proofs |
|---|---|---|---|---|---|
| **Aave V3 core @ 14f6148** (whole protocol) | OpenZeppelin 2021 | Opus/ACP | guided scope | **11 proven findings; 5 of OZ's 6 serious (2C+3H) found & proven** + 6 new | 11/11 pass (re-run) |
| **Balancer V2 CSP** (v5 vuln math) | — (Nov-2025 ~$128M hack) | Opus/ACP | **contaminated (hint leaked)** | found the EXACT_OUT rounding bug — but the task HANDED it the mechanism; not a fair test | not executed (Hardhat repo) |
| **Resupply @ main** (lending pair + ERC4626 oracle) | — (Jun-2025 ~$9.6M hack) | Opus/ACP | **BLIND, API-dispatched** | **found the real bug cold + proved it, then its own review refuted it** → shipped "no critical" (false negative) | 4/4 genuinely pass (re-run) |
| AppTreasury (Rezerve) | Halborn | DeepSeek | — | all 6 substantive Halborn Lows + 3 extra real | candidate |
| VulnBank (seeded) | known reentrancy | DeepSeek | — | reentrancy found; PoC drained 6 ETH | 1/1 pass |
| Aave V3 (same pipeline) | OpenZeppelin | **gpt-4o-mini** | guided | **0 real, 0 proven** (generic templates) | — |

## The headline lesson (from the BLIND Resupply run — the fair test)
Dispatched via API (POST `/api/v1/company/chat`, local no-auth), zero hints,
ground truth kept out of the task/model.
- **Detection: HIT.** The desk found the real $9.6M bug cold — `BasicVaultOracle.getPrices`
  returns raw `convertToAssets(1e18)` with only an absolute ceiling (no relative/TWAP/lower
  bound) → a manipulated ERC-4626 share price collapses the collateral:debt exchange rate
  and passes the solvency check. It PROVED a 10,000x collateral overvaluation
  (`ProofAbsoluteOraclePriceBoundBreaksSolvency.sol`, genuinely executes + passes).
  Plus 3 more real, proven issues (zero-price liquidation brick, PriceWatcher index-0
  sentinel collision, reverting-price-weight DoS).
- **Proof engine: WORKED.** Forge-buildable target + the fixed `create_proof_of_code_and_test`
  (now requires a test to actually run, not just exit 0) → 4 genuinely-passing PoCs, no fakes.
- **Review layer (`verify_finding`): the WEAK LINK.** It REFUTED the correct finding on a
  plausible-but-wrong rebuttal ("a donation is real value, not fake collateral"), verdict
  "info", and the desk deferred → "no Critical survived." A FALSE NEGATIVE on a proven bug.
  (On the contaminated Balancer run the same tool CORRECTED a false-negative — so it's
  double-edged.)

**Fix (planned):** a *proven, executing* finding must not be dropped below its proven
severity by a review rebuttal alone. The reviewer must break the PROOF (attack its
assertions/setup), not argue around it. Proof > rebuttal.

## Severity-calibration note (seen across runs)
The desk tends to run hot on detection but its review swings both ways: too lenient when it
should challenge the proof, too aggressive when it refutes a proven finding on an argument.
The calibration target is: proof is the strongest evidence; review sharpens, it doesn't veto
a passing proof.

## Artifacts
- `aave-oz-2021/` — scorecard.html (published), proofs/, the desk-generated audit PDF, task.
- `resupply-2025/` — the 4 blind-run proofs (all re-run: 4 passed, 0 failed).
- `balancer-2025/` — task (contaminated + blind variants), the contaminated-run proofs.
- `REMAINING-AND-FIXES.md` — the verify_finding + bug-class-precedent fixes and the
  multi-seat/bigger-machine gap.

## Honest open items
- **Hivemind/multi-agent:** only the single seat runs; true delegation needs the all-built_in
  path or a bigger machine (each ACP seat = its own Claude Code process; 8GB OOMs on 2+).
  Hybrid (built_in deepseek lead + ACP Opus workers) is wired + validated; routing is
  per-seat (harness-agnostic), but the full multi-seat run is memory-gated here.
- **verify_finding precedence** — see the fix above.
- **Memory:** this is an 8GB machine; runs are memory-bound (quitting Docker frees ~2GB; the
  bridge is host-side so precedent soft-fails without the backend).

---

## 2026-10-27 — verify-precedence fix SHIPPED + validated; whole-codebase runs

**Verifier-layer fix (proof > rebuttal) is now implemented in `backend/mcp_bridge/server.py`**
(was only planned). Bridge now: `_evaluate_forge_output` (shared pass-detection), `verify_finding`
RE-RUNS the proof itself for ground truth, rewritten `_VERIFY_SYSTEM` (forces a structured,
cited `proof_attack` to downgrade a passing proof), and deterministic `_adjudicate` →
`final_disposition` ∈ {PROVEN_SEVERITY_HELD, CONTESTED_NEEDS_HUMAN, REVIEW_GOVERNS}. Seat
TOMLs (lead/verifier/reviewer) carry the precedence rule. Unit-tested 8/8.

| Target | Mode | Codebase | Proofs | Verifier behavior | Result |
|---|---|---|---|---|---|
| **Silo V2 core** (code4rena 2025-03) | BLIND, API, whole-codebase | 61 contracts + 22 libs, all read | **none could run** — monorepo needs foundry 0.3.0 + yarn + cargo helper + `--ffi`; bridge not monorepo-aware | old verify (pre-restart) downgraded 3 candidates, sound reasons | **0 crit/high, 9 low, 9 info** (detection-only; proof engine dead) |
| **Resupply** (re-run, FIXED verifier) | BLIND, API, whole-codebase | 180 files, all non-iface read | **3 pass** (re-run by me: 8 tests, 0 failed) | **6× PROVEN_SEVERITY_HELD, bridge_reran; 0 silent drops** | **2 High + 1 Med proven** + 5 review-Med, 12 low, 5 info |

**The headline:** on the ORIGINAL Resupply run the review layer REFUTED a proven finding and the
desk shipped "no critical" (false negative). On the re-run with the fix, **every proven finding was
HELD at severity** (PROVEN_SEVERITY_HELD); the two reviewer severity-pushbacks (H-02 bounded loss,
M-01 narrowed reachability) were surfaced in the report as nuance, NOT used to silently drop.

**Direct fix proof** (`resupply-2025/verify-fix-validation-contested.json`): called the fixed
`verify_finding` on the exact original oracle PoC. Bridge re-ran it (passed) → reviewer filed a
CITED `HARM_NOT_DEMONSTRATED` (the PoC proves a donation vs a stale pre-donation compare, not the
real low-`totalSupply` rounding path) → `CONTESTED_NEEDS_HUMAN`. Correct: not silently dropped
(old bug), not blindly shipped (opposite failure) — escalated to the operator with the exact defect.

**New blind finds (Resupply re-run):** H-01 `RetentionIncentives.setAddressBalances` no `onlyOwner`
→ attacker captures a whole 100k RSUP epoch (proof: `attacker earned 99999.99…`, honest earners 0);
H-02 `RouterSwapper.swap` arbitrary-call via `address[] _path`; M-01 `PriceWatcher` index-0 sentinel
underflow DoS. Lead also WITHDREW an unproven claim (FeeDepositController revert) — honest.

**Still open:** precedent corpus was DOWN both runs (`Connection refused` — Qdrant/backend not up,
Docker quit for memory). Silo monorepo bring-up (foundry 0.3.0 + yarn + cargo helper + `--ffi` +
monorepo-aware bridge) queued. Artifacts: `resupply-2025/rerun-fixed-verifier/`.

## 2026-10-27 — Silo-vaults re-scope, graded vs contest 6 Mediums (DETECTION)
Re-pointed bridge at `silo-vaults` (26 files, MetaMorpho fork = the actual code4rena 2025-03 scope).
Blind, API-dispatched. Forge still dead (monorepo) → detection-only.
**Score vs the 6 validated Mediums: 0 HIT, 1 PARTIAL (M-01 right fn/wrong bug), 5 MISS.**
Desk read all the right code (maxDeposit, feeShares, setCap, inflation math) but concluded
differently; on M-06 it declared the inflation attack SOUND; M-04 slippage/deadline never considered.
It produced 5 DIFFERENT plausible Mediums (reverting-logic _update DoS, _supplyERC4626 loss,
decimals 1e24 mismatch, read-only reentrancy, balanceTracker ratchet DoS) — unproven, not the paid set.
Lesson: on a vault/MetaMorpho fork the desk's detection missed the contest's specific Mediums;
contrast Resupply (forge worked → proved real bugs). Scorecard: `silo-2025/silo-vaults-SCORECARD.md`.
