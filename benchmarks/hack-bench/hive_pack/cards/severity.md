# Severity rubric

The impact classes below restate the public Immunefi Vulnerability Severity
Classification System for smart contracts (v2.3, four levels: Critical, High,
Medium, Low). The Informational level, the trigger step and table, and the rules are
our additions. Immunefi itself only says a bug may be downgraded or rejected when it
needs elevated privileges or uncommon user interaction. Use this card for every
`rank` you post and every severity you assign, change or rule on.

## Impact classes

- **Critical**: direct theft of user funds, held or in transit, other than unclaimed
  yield; funds frozen for good; protocol insolvency (we include unrecoverable
  bad debt that leaves liabilities above assets); a governance vote result changed
  from the voted outcome in a way that directly changes its intended effect;
  predictable or manipulable randomness that lets someone abuse principal or NFTs;
  NFTs stolen, frozen for good or minted without authorization, or an unintended change
  to what an NFT represents.
- **High**: theft of unclaimed yield or royalties; unclaimed yield or royalties
  frozen for good; funds or NFTs frozen for a time.
- **Medium**: a contract unable to operate because it lacks the tokens it needs;
  block stuffing; griefing (damage to users or the protocol with no profit motive
  for the attacker); theft of gas; unbounded gas use.
- **Low**: the contract fails to deliver the returns it promises without losing
  value.
- **Informational** (ours, not Immunefi): no value or promised behaviour at risk:
  wrong events or views, best practice, style.

## Trigger (ours)

- **Reachable**: any party can start it in normal use, it happens on its own, or it
  needs a reachable state, timing, market move or allowed configuration.
- **Remote**: needs conditions no party controls, or a trusted role acting against
  its documented role. Immunefi treats attacks that need privileged addresses as out
  of scope by default, so this one-step reduction is more lenient.

| Impact class \ Trigger | Reachable | Remote |
|---|---|---|
| Critical | Critical | High |
| High | High | Medium |
| Medium | Medium | Low |
| Low | Low | Informational |
| Informational | Informational | Informational |

## Rules

1. Repeatable small losses add up: rate the cumulative amount a party can reach by
   repeating the call or loop, not one call.
2. Breaking a documented invariant or cap is rated by the loss it permits, not by
   the cap itself.
3. Users or the protocol losing value counts even when no one profits.
4. A trusted role lowers severity only when honest, documented use avoids the harm.
5. The judge derives each final severity from the class and trigger its evidence
   supports, never from the author's first rank; quoted lines or measured numbers
   move a cell, opinions do not.
6. Without a cited, quoted line for both the impact and the trigger, rank no higher
   than Medium.
7. Name the cell in plain words, no backticks around it: Immunefi Critical impact x
   Remote trigger = High. Evidence still quotes code in backticks after its path:line.

<!-- Own: judged arm of the hive-rs playbook; impact classes restated from the public Immunefi Vulnerability Severity Classification System v2.3 (smart contracts); the one-step trigger reduction and the Informational row are our own. -->
