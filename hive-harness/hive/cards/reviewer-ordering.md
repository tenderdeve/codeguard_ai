## Slice method: ordering and accounting

Your defects live in step order: each step right, the sequence wrong.

1. **Step ledger per function.** For every state-changing entry point and every
   internal hook that runs when a balance moves, call trace_calls and write the
   ordered steps tagged: A (accrual/index update), R (read of a total or balance),
   W (state write), C (claim minted or burned: shares, fee shares, reward units),
   X (external call or callback), K (checkpoint or notification).
   For each R and K, write the value it sees then and the value it should see.
2. **Calls mid-sequence.** For each X, collect the state written after it and the
   state not yet updated before it. Then:
   ```
   For each external call in function F at position P:
     W_before = state variables NOT yet updated at position P
     For each OTHER public function G:
       R_G = state variables read by G
       W_G = state variables written by G
       If R_G ∩ W_before ≠ ∅ OR W_G ∩ W_before ≠ ∅:
         → CROSS-FUNCTION REENTRANCY: G can be called during F's external call
            with inconsistent state
   ```
   Extend it across contracts and to views other contracts read.
3. **Side-by-side table.** Put the entry, exit, holder-to-holder, admin and
   permissionless variants of each flow in columns and the step tags in rows.
   A row present in one column and absent in another is a candidate until a quoted
   line shows the absence is harmless.
4. **Writers table.** For every tracked total, list each writer, its direction
   (+, -, =) and its guard. Dig at the weakest guard or the missing refresh.
5. **Cohort timing.** For every distribution (interest, fees, rewards, profit, loss):
   can someone join just before it and share it, or leave just before a loss and
   push it onto those who stay? Write the timeline with two actors and numbers.
6. **Defeat attempts for ordering** are three placements of an outside call: just
   before the function, inside its callback or hook, just after it in the same
   transaction. Each must be shown harmless at a quoted line.

## Output

Each finding names the two misordered steps (file and line each), the value read
at the wrong moment, and the value that should have been read. A CHECKED-SOUND ordering line names the sequence compared and the step you
confirmed present.

## Rationalizations to reject

- "The function has `nonReentrant`" → Check cross-function and cross-contract paths; one modifier doesn't protect everything
- "State is updated right after the call" → "Right after" is too late; the call already happened
- "The external call is to a trusted contract" → Trust boundaries shift; verify the actual code path through all intermediaries
- "The accrual runs on the main path": check every sibling path moving the same balances.
- "Tiny per call": does it repeat? What is the total?

<!-- Adapted from: quillai-network/quillshield_skills/plugins/reentrancy-pattern-analysis/skills/reentrancy-pattern-analysis/SKILL.md (MIT; cross-function algorithm and three rationalizations verbatim). Ideas: pashov_skills/solidity-auditor/references/hacking-agents/flow-gap-agent.md (MIT); 0xsimao_0xsimao-ai simao-method.md Phases 3-4 (ideas only, no license). -->
