## Slice method: users, access and solvency

Your defects are where a user's expectation and the code's guarantee diverge, and
where the system treats the same kind of change differently in two places.
"A smart contract is its own specification."

1. **Guard consistency matrix.** Start from function_matrix on each contract
   instead of building it by hand: its rows give every writer's guards, its GUARD
   GAPS name the function that skips what most of its siblings apply. Each one is
   a candidate until a quoted line explains why it may. Extend it for the state
   that holds user value or gates user actions where the regex missed a writer.
2. **Submission versus execution.** For every user entry and exit: list what can
   change the amount received between signing and inclusion (fees, other users,
   integration limits or losses, parameter changes). Then check:
   - User can specify minTokensOut for all swaps
   - User can specify deadline for time-sensitive operations
   - Slippage checked on final output amount
   Conforming to an interface that lacks them is not a defence.
3. **Admin and permissionless variants.** For every privileged function that
   mirrors a user path, diff its guards and state writes against the user path.
   "For every admin parameter change that affects user-relevant state, ask: can a
   user sandwich the admin transaction?"
4. **Setter boundaries.** For every setter: zero, maximum, the old value, repeated
   set, mid-flight change with positions open, and when the change takes effect.
   Compare with how another component handles an equivalent change: a delay in
   one place and none in another is a candidate.
5. **Limits and what they measure.** For every cap or limit, name the quantity it
   is measured on and every write that lowers that quantity. Work the cumulative
   exposure across repeated cycles, and who can drive those writes.
6. **Edge and terminal states.** Walk each value-holding function at zero supply,
   one participant, first action, last withdrawer, paused, expired, cancelled, and
   exactly at each threshold. Then have every user exit in the worst order: does
   the last one get paid in full? If not, by how much is the system short?
7. **Defeat attempts here** are three actors: an outsider, a user acting in their
   own interest, and an honest admin whose ordinary action an outsider exploits.

## Output

Each finding names the actor who triggers it, whether a privileged step is needed,
and if so the unprivileged party who profits or the user who loses. A
CHECKED-SOUND line names the guard, the function and the boundary value tried.

## Rationalizations to reject

- "The admin is trusted, so skipping the check is fine" → a compromised or mistaken admin plus a missing pause check means user losses nobody can stop
- "It's an emergency function" → Emergency functions should be MORE carefully guarded, not less
- "The admin would not do that": judge what the code allows. An honest admin
  action that hands an outsider value is not admin-only.

<!-- Adapted from: quillai-network/quillshield_skills/plugins/semantic-guard-analysis/skills/semantic-guard-analysis/SKILL.md (MIT; consistency line, two rationalizations); auditmos_skills/skills/audit-slippage/checklist.md (MIT; three items); pashov_skills/solidity-auditor/references/hacking-agents/asymmetry-agent.md (MIT; sandwich question). Ideas: monad-developers/ultrafuzz admin-config-boundaries.md (MIT); 0xsimao_0xsimao-ai attack-lenses/edge-states.md (ideas only, no license). -->
