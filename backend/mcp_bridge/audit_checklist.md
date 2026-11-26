# Audit checklist

Work through every in-scope contract. For each external or public function that
changes state, ask which of the classes below can apply, then check them against
the code. Record each class per contract as FOUND, CHECKED-SOUND (say what you
tried, with numbers for pricing, share and rounding classes) or N/A, under an
"Areas reviewed" heading in your notes and report. Use function_matrix to spot
asymmetries between sibling functions: a check one writer skips, state that only
moves one way, a stored parameter nobody bounds.

## Access and lifecycle
1. Authorization logic: Map every actor and the functions each may call. Look for state-changing or fund-moving functions missing a caller check, wrong visibility, authorization via the transaction origin, checks on the wrong address (caller vs. owner vs. receiver), privileges handed over in one step, and functions that trust any caller to act on behalf of another user.
2. Initialization and upgrades: Check that initializers run exactly once, cannot be front-run, and that implementation contracts behind proxies are initialized or disabled. On upgrades, look for storage layout collisions or reordering, inheritance-order changes, immutables out of sync with the proxy, unprotected upgrade authorization, and self-destruct or delegatecall reachable in implementations.
3. Reverse paths: Every entry action needs a matching exit (enter/exit, stake/unstake, lock/unlock, borrow/repay, issue/burn). Check that the reverse path exists, cannot be blocked or paused while the forward path stays open, undoes all state the forward path set, and that doing then undoing an action, or calling with source equal to destination, never leaves a profit or residue.
4. Bounds on admin parameters: Privileged setters for fees, rates, thresholds, durations, addresses and oracles should validate ranges and non-zero values, emit events, and take effect behind a timelock rather than instantly. Look for parameter changes that apply retroactively to existing positions, admin paths able to take user funds, and pause switches that trap users.

## Value accounting
5. Share and exchange-rate math: Verify asset-to-share conversions in both directions, especially when supply or total assets is zero or tiny. Look for first-depositor and donation inflation of the share price, mixed decimals between assets and shares, preview or convert functions used as prices, and conversions that diverge between the asset-in, shares-out, asset-out and shares-in paths.
6. Rounding direction: Every division should round in favor of the protocol: down when giving shares or assets to users, up when taking them. Look for division before multiplication, precision loss that can be repeated or amplified across many small calls, rounding to zero that lets actions bypass fees or checks, and inconsistent rounding between paired view and mutating functions.
7. Accrual order: Interest, rewards, fees and index updates must be accrued before any balance, supply, rate or parameter they depend on changes. Look for state changes that skip the accrual hook, stale indices read by views or other contracts, parameter updates applied retroactively to unaccrued periods, and accrual that can be triggered or skipped by users to their advantage.
8. Distribution order: When value is split among parties (users, fees, reserves, liquidators, reward pools), check the sequence and the base each share is computed on. Look for later recipients receiving a remainder that is wrong or negative, fees taken from an already-reduced amount, reward rates set before new stake is counted, and claims that settle before distributions are recorded.
9. Step-wise income: Rewards, yield or exchange-rate updates that arrive in discrete jumps can be captured by entering just before and leaving just after. Look for deposits or stake timed around harvests, rebases or reward notifications, missing vesting or smoothing of income, reward periods that can be restarted or diluted, and same-block entry-then-exit.
10. Conservation: Sum of user balances, shares or debts should match the recorded totals and actual holdings. Look for one-sided updates to a balance without its total, issue or burn paths that skip accounting, value created by splitting or merging positions, operations whose result differs when done once versus in smaller parts, and leftover dust or locked funds no path can recover.

## Pricing and external state
11. Oracle inputs: Validate every price feed read: non-zero and positive values, staleness against the feed's heartbeat, round completeness, decimals, sequencer uptime on rollups, and behavior when the feed reverts or is deprecated. Check the feed matches the asset actually held, supports all target chains, and that min/max bounds or fallback sources cover flash crashes.
12. Derived prices: Prices computed from pool reserves, token balance ratios, spot slots, vault share prices or LP valuations can be moved within one transaction, often with flash-loaned capital. Check whether time-weighted or external prices are used instead, whether the averaging window is adequate, and how decimals and chained conversions between several feeds compose.
13. Integrated protocols: For each external protocol, check assumptions about its return values, fees, pause and deprecation states, liquidity or utilization limits, reward claims, callbacks, and upgradeability. Look for unverified callback senders, unwhitelisted pools or targets, ignored partial fills or refunds, malicious implementations that conform only to the interface, and cross-chain message validation.
14. User protection on entry and exit: User-facing swaps, deposits, withdrawals and redemptions should accept a user-specified minimum output or maximum input and a deadline, enforced at the final step before funds move. Look for hardcoded or on-chain-computed slippage, missing protection where share price or fees can shift between submission and execution, and no way for externally owned accounts to bound losses.

## Tokens
15. Non-standard tokens: Check behavior with tokens that return no boolean or false instead of reverting, charge fees on sends, rebase, have hooks that reenter, use low or high decimals, block or pause addresses, revert on zero amounts or large approvals, need approval reset to zero, have multiple addresses, flash-minting, or are upgradeable. Use safe token-call wrappers and define which tokens are supported.
16. Balance-based accounting: Logic that reads the contract's own token or native balance can be skewed by direct transfers, force-fed ether, donations, rebases or airdrops. Look for prices, shares or invariants derived from raw balances, amounts credited by the requested value rather than the measured balance change, and strict equality checks on balances.

## Calls and control flow
17. Arbitrary calls: Look for user-controlled call targets, calldata, delegatecall targets or function selectors, and multicall helpers. These can spend the contract's approvals, move its assets, or run code in its storage context. Check target whitelisting, contract-existence checks before low-level calls, handling of call return values and return-data size, and hardcoded gas stipends.
18. Reentrancy: State must be finalized before external calls, including token transfers with hooks, native transfers, safe-minting and receive callbacks, and calls to integrations. Check cross-function and cross-contract reentrancy into a different entry point, read-only reentrancy where view functions return stale values mid-call, and guard coverage on every function sharing the affected state.
19. Denial of service: Look for unbounded loops over user-growable arrays or queues, push-based payments where one reverting or blacklisted receiver blocks everyone, dust entries that clog processing, dependence on state others can change, insufficient gas forwarded to subcalls, external calls that can revert a critical path, and a reverting oracle or integration halting withdrawals or liquidations.
20. Signatures: Signed messages must bind a nonce, chain id, verifying contract, intended caller or recipient and deadline. Check for replay across chains, contracts or after failure, malleable signatures, an ecrecover zero-address result treated as valid, ambiguous packed encoding of variable-length arguments, contract-signer support, and permit calls that can be front-run into a revert.

## Arithmetic and data structures
21. Sentinels and edges: Probe zero, one, maximum and empty values, first and last loop iterations, empty arrays, duplicate entries, and removal from the middle of lists. Look for zero used as both "unset" and a valid value, off-by-one comparisons, deleted map entries leaving stale fields, zero-hash or empty Merkle proofs accepted, and self-referential inputs such as the protocol's own contracts.
22. Unchecked math and casts: Review every unchecked block, inline assembly arithmetic and older-compiler code for overflow or underflow. Look for downcasts that silently truncate, signed-to-unsigned conversions, time-unit and small-type literals that overflow, intermediate products that overflow before division, and checked-math reverts that create denial of service in otherwise valid states.
23. Division by zero: Find every denominator: total supply, total assets, liquidity, price, time elapsed, collateral, weights and user-supplied divisors. Check what happens when each is zero, for example when the pool is empty, the last user exits, a price feed returns zero, or two actions happen in the same block, and whether the revert blocks a critical path or a missing check yields a wrong result.

## Solvency and liquidation
24. Health checks: Every action that can reduce collateral or increase debt (exits, borrows, sends of collateral tokens, parameter changes) should re-check solvency afterwards using current prices and accrued interest. Look for skipped checks on some paths, checks performed before state changes, stale or manipulable prices in the check, and comparison operators wrong at the threshold.
25. Liquidation: Check that unhealthy positions can always be liquidated: during pauses, when the oracle reverts, for dust positions with no incentive, when the borrower front-runs with a tiny top-up, or when collateral transfers fail. Look for liquidators receiving less than expected, profitable self-liquidation, bad debt left unaccounted, and liquidation and repayment not toggled together.
26. Caps and limits: Supply, borrow, entry, issuance and exit caps or rate limits must be enforced on every path that changes the capped quantity, including indirect and batched paths. Look for caps checked against stale or pre-update values, caps bypassable by splitting across accounts or transactions, minimum-amount limits enabling dust griefing, and limits that block exits.

## Time and ordering
27. Front-running and sandwiching: Assume any pending transaction is visible. Look for two-step actions, get-or-create and initialization patterns, approval changes, oracle updates, reward notifications, Merkle claims and parameter changes that can be front-run or sandwiched, value-moving actions lacking slippage bounds, and commit-reveal schemes not bound to the committing user.
28. Timestamps and block-dependent logic: Block timestamps and numbers are miner- or sequencer-influenced and differ across chains and rollups. Check that they are not used for randomness, that short windows tolerate drift, that elapsed-time math handles same-block and very long gaps, that block number is not assumed to measure time, and that actions are not exploitable by acting within a single block.

## Proof policy
- Prove with a Foundry test that deploys local mocks for every external
  dependency. A mainnet fork is never required: rebuild the state you need
  (supply, balances, prices) with mocks and show the arithmetic consequence.
- Rank Critical or High only when the proof executes and passes.
- A candidate with a concrete, line-cited trigger whose proof failed or was not
  attempted is still reported, as Medium, marked
  "Proof: unproven (<reason>); potential <severity>". Drop a lead only after a
  mocked proof shows it cannot happen, and say why.
