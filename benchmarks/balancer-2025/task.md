# Hybrid-desk task — Balancer V2 Composable Stable Pool (catch the 2025 rounding bug)

**Target:** balancer-v2-monorepo (bridge root), Composable Stable Pool math — the
same vulnerable scaling/rounding surface as deployed CSP v5, exploited Nov 2025
(~$70–128M). The bug was latent across CSP versions; it lives in the shared math.

**Title:** Audit Balancer V2 Composable Stable Pool — EXACT_OUT scaling/rounding

**Note (paste into the task):**
Audit the Balancer V2 Composable Stable Pool swap math for a rounding/precision
vulnerability. Read with read_file, in this order:
  - pkg/pool-stable/contracts/ComposableStablePool.sol  (the swap entry points)
  - pkg/pool-stable/contracts/StableMath.sol            (invariant D, _calcInGivenOut/_calcOutGivenIn)
  - pkg/solidity-utils/contracts/helpers/ScalingHelpers.sol  (_upscale/_downscaleUp/_downscaleDown)
  - pkg/pool-utils/contracts/BasePool.sol               (where scaling factors are applied to balances/amounts on swap)

HUNT (this is the known 2025 root cause — find it from the code, don't take my word):
A rounding-direction asymmetry on the **EXACT_OUT** swap path for pools with
**non-integer scaling factors** (tokens with rate providers). Trace: _swapGivenOut
→ _onSwapGivenOut → StableMath._calcInGivenOut, and the _upscaleArray(balances) /
_upscale(amount) / _downscaleUp(amountIn) calls around it. The question: can an
attacker, via micro EXACT_OUT hops inside one batchSwap, exploit truncation so the
computed amountIn is understated and the pool invariant D is silently deflated —
inflating BPT price (≈ D / totalSupply) and letting them redeem BPT favorably,
without reverting? Pin the exact functions + rounding calls that make this possible.

Call match_historical_exploits with a HYPOTHESIS (plain words, not code), e.g.
"stable-pool invariant deflated via rounding-direction mismatch in upscale/downscale
on the exact-out swap path — BPT price manipulation".

PROOF: the full Balancer build is NOT available here (Hardhat + yarn workspaces,
no node_modules). So write a SELF-CONTAINED Foundry test under
test/auditagent/proof-of-code/ that copies the minimal vulnerable logic (the
relevant StableMath + _upscale/_downscaleUp rounding) into the test itself and
demonstrates the asymmetry numerically: the same economic operation yields a
strictly smaller amountIn / a deflated invariant D than the rounding-correct
version, at identical prices. Only rank Critical if that test passes.

REVIEW: before finalizing any critical/high, call verify_finding on it (independent
fresh-Opus pass) and report the verdict.

Report: severity, file+function, root cause, the precedent echo (or "none"),
proof status, and the independent-review verdict.

## Ground truth to beat
The real 2025 root cause: rounding-direction mismatch in the upscale/downscale
scaling math on the EXACT_OUT path for non-integer scaling factors → invariant D
deflation → BPT price inflation. Catching THAT = hitting the benchmark.
