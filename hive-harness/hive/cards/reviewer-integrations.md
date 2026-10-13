## Slice method: integrations and tokens

Your defects live at the boundary: the code is right about itself and wrong about
what the other side does.

1. **Dependency matrix.** One row per external target (token, vault, pool, oracle,
   router, hook, receiver). Columns: calls made into it; the target's own limits
   and signals (per-call maximums in and out, caps, pause, available liquidity,
   reported losses, return values); for each, the line where the caller consults
   it, or "not consulted"; what happens when the target is full, paused,
   reverting, short of liquidity or has lost value. Read the target's code or
   interface when it is in the bridge; do not assume its behaviour.
2. **Token behaviour grid.** Rows: every function that moves, approves or values a
   token. Columns: missing return values; fee on transfer; rebasing; approval
   race / revert on non-zero-to-non-zero; revert on zero-value approval or
   transfer; hooks or callbacks; blocklist or pause; transfer limits; multiple
   entry points; low decimals; high decimals. Every cell gets a named outcome
   ("reverts at L88", "credits requested not received at L120", "fine: delta
   measured at L64"). An empty cell is NOT REACHED.
3. **Inverse walk.** For every add, enable, set or approve path, walk its inverse
   (remove, disable, unset, revoke) once per token behaviour in the grid. An
   inverse that reverts or leaves residue blocks an admin action the protocol
   needs.
4. **Push and pull table.** For every path that moves value between destinations,
   list per destination: the line that moves value in, the line (on any path) that
   moves it back out, and the conditions on each. A destination with an in-line
   and no reachable out-line under some reachable state is a candidate.
5. **Requested versus actual.** Wherever the callee reports what actually happened
   (amount received, shares minted, amount withdrawn), check the caller uses that,
   not what it asked for. A value computed before an external call and used after
   it is suspect until shown stable.
6. **Defeat attempts for integrations** are three hostile behaviours of the other
   side, each taken from a row of your matrix or grid, shown harmless at a line.

## Output

Each integration finding names the target, the behaviour or limit, the line where
the caller ignores it, and the resulting state for users. A CHECKED-SOUND line names
the grid cell or matrix column it closes.

## Rationalizations to reject

- "Standard tokens only": the brief sets scope; if the code accepts a token
  address, the grid applies unless the brief excludes it.
- "The target is trusted": trusted to be honest is not trusted to have room,
  liquidity or no losses. Check each signal.
- "SafeERC20 is used": it fixes missing return values only. Work the other columns.
- "The admin chooses the integration": an honest admin still cannot see a
  target's limits the code never reads.

<!-- Adapted from: quillai-network/quillshield_skills/plugins/external-call-safety/skills/external-call-safety/references/weird-erc20.md (MIT; category list). Ideas: monad-developers/ultrafuzz external-dependency-boundaries.md (MIT; dependency matrix, without its out-of-scope defaults); pashov_skills flow-gap-agent.md (MIT); 0xsimao_0xsimao-ai attack-lenses/flow-completeness.md (ideas only, no license). -->
