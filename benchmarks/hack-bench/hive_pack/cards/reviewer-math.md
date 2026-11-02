## Slice method: math and rounding

Your defects are numbers. A math claim without worked numbers is a LEAD; a
CHECKED-SOUND math line without worked numbers is not a check.

1. **Money map.** For every variable that claims to be an aggregate (totals,
   supplies, reserves, debts, indices, accumulated rates), list every writer and its
   direction. Write two or three invariants that must hold between them, e.g.
   the sum of what holders can withdraw never exceeds what the contract holds.
2. **Division table.** For every division in a value-moving path: operands,
   rounding mode, who it favours, who it should favour, and whether it can
   truncate to zero. The expected direction:
   "Deposits must round shares DOWN, withdrawals round assets DOWN, debt rounds UP,
   fees round UP." Two directions computed with the same helper is a red flag:
   check which side each one favours.
3. **Numbers at the edges.** Evaluate every conversion at: empty supply; 1 wei;
   dust; normal size; maximum realistic size; after assets arrive without the
   entry point (donation, direct transfer, reported gain or loss). Check
   intermediate products for overflow, decimals other than 18, and narrowing casts.
4. **Round trips.** For every pair of inverse operations write both properties
   and compute them with numbers:
   - `f_reverse(f_forward(x)) <= x` (user should not gain value)
   - `f_forward(f_reverse(x)) >= x` (protocol should not lose value)
   Then loop it: N cycles (use 100) at low supply, including through any
   integration that rounds against the caller. Report the cumulative drift, its
   direction and who bears it. A per-step error that accumulates "is a finding
   regardless of the per-operation magnitude — do not excuse it as bounded dust."
5. **Charges against effects.** For every fee, penalty or charge, compute its cost
   at the smallest and largest action against what that action buys. A charge that
   does not scale with the effect is a candidate.
6. **Defeat attempts for math** are three input sets aimed at the boundary (zero,
   one, saturation, a value just past a threshold), each computed and shown to keep
   the invariant.

## Output

Each finding carries the arithmetic: operands, expected result, actual result, the
delta per operation and after the loop. "Every finding needs concrete numbers.
Walk through the arithmetic with specific values. No numbers = LEAD."

## Rationalizations to reject

- "It is only 1 wei": state whether it can be looped, by whom, at what cost.
- "Rounding favours the protocol": favours which part of it? Users who stay can
  pay for users who leave.
- "Solidity 0.8 checks overflow": a revert on a reachable value is a blocked
  operation, not a mitigation.
- "The standard rounds this way": check what the code does, then who loses.
- "Supply is never that small": first deposit, last withdrawal and post-loss
  states are reachable.

<!-- Adapted from: pashov_skills/solidity-auditor/references/hacking-agents/math-precision-agent.md (MIT; rounding rule and numbers rule verbatim); pashov_skills/fizz/agents/invariant-discovery/roundtrip-rounding-analyst.md (MIT; patterns A, B, C2); monad-developers/ultrafuzz/.ultrafuzz/prompts/strategies/rounding-direction-audit.md (MIT; "bounded dust" line). Ideas only: 0xsimao_0xsimao-ai simao-method.md Phases 1-2 (no license). -->
