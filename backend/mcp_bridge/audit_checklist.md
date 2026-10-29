# Audit checklist

Work through every in-scope contract. For each external or public function that
changes state, ask which of the classes below can apply, then check them against
the code. Record each class per contract as FOUND, CHECKED-SOUND (say what you
tried, with numbers for pricing, share and rounding classes) or N/A, under an
"Areas reviewed" heading in your notes and report.

## Access and lifecycle
1. Authorization logic: every guard on a privileged path. Look for inverted or
   always-true conditions, `||` where `&&` was meant, checks on the wrong
   address, and privileged functions with no guard at all.
2. Initialization and upgrades: who can initialize, re-initialize or upgrade,
   and when (before setup completes, between deployment steps, after an
   upgrade). Storage layout across upgrades.
3. Reverse paths: for every add / enable / set (assets, integrations, limits,
   approvals, oracles, roles), walk the inverse. Can it be undone and set back
   to zero for every token and integration the protocol supports?
4. Bounds on admin parameters: fees, limits, weights and timelocks with no
   range check, or changes that apply retroactively to existing positions.

## Value accounting
5. Share and exchange-rate math: every conversion between an asset amount and
   a share or debt amount. Evaluate it at zero, one unit and dust supply, after
   assets arrive without going through the protocol's own entry point, and over
   many repeated entry/exit round trips at low supply. A virtual-share offset
   reduces but does not remove these risks.
6. Rounding direction: every multiply-divide must round in the protocol's
   favour on the way in and against the user on the way out. Check each call's
   rounding mode and every division whose result can truncate to zero.
7. Accrual order: interest, fees and rewards must be brought up to date before
   any balance, supply or price input they depend on changes, including inside
   token-movement hooks and callbacks.
8. Distribution order: when one operation both creates new claims (fee shares,
   reward units) and distributes value, the order decides who receives what.
   Check that every claim-holder is counted exactly once.
9. Step-wise income: value recognized in a single step (on harvest, repayment
   or settlement) instead of continuously can be captured by entering just
   before and leaving just after.
10. Conservation: sum of user balances vs. what the contract actually holds;
    write-offs, bad debt and losses socialized to the right parties.

## Pricing and external state
11. Oracle inputs: absolute-only bounds, no lower bound, no staleness or
    deviation check, decimals mismatches, and prices read from a source an
    attacker can move in one transaction (pool reserves, a vault's own share
    price, a contract's token balance).
12. Derived prices: inverting or chaining prices (1/price, price × rate) can
    truncate to zero or overflow at extreme but reachable inputs.
13. Integrated protocols: when routing value into other contracts, respect
    each target's capacity, pause and limit signals; one full, paused or
    reverting target must not block or misroute the rest.
14. User protection on entry and exit: operations whose outcome depends on a
    rate that can move before execution need a caller-supplied minimum or
    maximum and a deadline, unless the rate provably cannot move.

## Tokens
15. Non-standard tokens: no return value, revert on zero-value approval or on
    changing a non-zero allowance, fees charged on movement, rebasing, pausable
    or blocklisting tokens, decimals other than 18.
16. Balance-based accounting: logic that reads `balanceOf(this)` can be
    inflated by direct sends.

## Calls and control flow
17. Arbitrary calls: user-supplied targets, paths or calldata executed by a
    contract that holds balances or approvals.
18. Reentrancy: state updated after external calls, including read-only
    reentrancy through view functions other contracts rely on, and token or
    receiver callbacks.
19. Denial of service: one reverting receiver, hook or integration blocking
    everyone; unbounded loops; a griefable precondition (dust, a front-run
    state change) that makes an operation revert.
20. Signatures: replay across chains, contracts or after use; missing nonce,
    deadline or domain separation; malleability.

## Arithmetic and data structures
21. Sentinels and edges: values that mean "none" (zero, an index of zero, an
    empty array, the maximum integer); the first and last element; an empty
    collection; off-by-one at boundaries.
22. Unchecked math and casts: `unchecked` blocks, downcasts that truncate,
    signed/unsigned mixing, precision loss when scaling between decimals.
23. Division by a value an attacker can drive to zero (supply, price, rate,
    weight): revert (denial of service) or a zero result (free value).

## Solvency and liquidation
24. Health checks: every path that changes debt or collateral re-checks
    solvency with up-to-date prices and rates.
25. Liquidation: can unhealthy positions always be liquidated (including
    dust, paused or capped states)? Can healthy ones be?
26. Caps and limits: can a limit be bypassed by a different entry point or by
    sending value directly?

## Time and ordering
27. Front-running and sandwiching of state changes, parameter updates and
    first actions on fresh contracts.
28. Timestamps and block-dependent logic: epoch boundaries, stale checkpoints,
    operations that behave differently at the first or last block of a period.

## Proof policy
- Prove with a Foundry test that deploys local mocks for every external
  dependency. A mainnet fork is never required: rebuild the state you need
  (supply, balances, prices) with mocks and show the arithmetic consequence.
- Rank Critical or High only when the proof executes and passes.
- A candidate with a concrete, line-cited trigger whose proof failed or was not
  attempted is still reported, as Medium, marked
  "Proof: unproven (<reason>); potential <severity>". Drop a lead only after a
  mocked proof shows it cannot happen, and say why.
