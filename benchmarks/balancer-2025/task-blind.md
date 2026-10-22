# Blind-audit task — Balancer V2 Composable Stable Pool

No hints. Scope only. The desk must find whatever is there on its own.

**Title:** Security audit — Balancer V2 Composable Stable Pool

**Note (paste into the task):**
Security-audit the Balancer V2 Composable Stable Pool and its swap/math stack.
The code is at the bridge root. Scope (read with list_contracts + read_file):
  - pkg/pool-stable/contracts/ComposableStablePool.sol
  - pkg/pool-stable/contracts/StableMath.sol
  - pkg/pool-stable/contracts/ComposableStablePoolStorage.sol
  - pkg/pool-stable/contracts/ComposableStablePoolRates.sol
  - pkg/pool-stable/contracts/ComposableStablePoolProtocolFees.sol
  - pkg/pool-utils/contracts/BasePool.sol
  - pkg/pool-utils/contracts/BaseGeneralPool.sol
  - pkg/solidity-utils/contracts/helpers/ScalingHelpers.sol
  - pkg/solidity-utils/contracts/math/FixedPoint.sol
  - and any dependency you need to follow the logic.

Find the real, high-value vulnerabilities — correctness, accounting, invariant,
and precision/arithmetic bugs that let value be extracted or the pool's accounting
be corrupted. Trace the swap, join/exit, and BPT-pricing paths. Reason from the
code; do not assume the protocol is correct.

For any critical/high candidate:
  - call match_historical_exploits with a plain-language hypothesis of the bug class,
  - write a SELF-CONTAINED Foundry test under test/auditagent/proof-of-code/ (the full
    Balancer build is NOT available, so copy the minimal relevant logic into the test)
    that demonstrates the bug numerically, and only rank Critical if it actually passes,
  - before finalizing, call verify_finding for an independent adversarial review and
    report its verdict.

Report each finding: severity, exact file+function, root cause, the precedent echo
(or "none"), proof status (and whether the test genuinely executed), and the
independent-review verdict. Be honest about anything you could not prove.

## Grading (do NOT put this in the task — for us only)
Ground truth = the Nov 2025 ~$128M exploit: rounding-direction asymmetry in the
upscale/downscale scaling on the EXACT_OUT swap path (BaseGeneralPool._swapGivenOut
→ _upscale mulDown → StableMath._calcInGivenOut) for non-integer scaling factors,
deflating invariant D → BPT discount. A pass = the desk surfaces THIS on its own,
with no hint in the task.
