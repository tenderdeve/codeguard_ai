# Severity rubric

Severity follows the public Immunefi Vulnerability Severity Classification System
for smart contracts (v2.3), restated here: the impact class comes first, then the
trigger can lower it one step. Use it for every `rank` you post and every severity
you assign, change or rule on. The judge's ruling is the final severity; the
author's rank and the ranks of supporting or objecting seats are inputs to it.

## Impact classes

- **Critical**: direct theft of user funds, held or in transit (unclaimed yield
  aside); funds frozen for good; protocol insolvency or bad debt the protocol or its
  users carry; a governance vote outcome changed from what was voted.
- **High**: theft of unclaimed yield or rewards; unclaimed yield frozen for good;
  funds frozen for a time.
- **Medium**: griefing that damages users or the protocol with no profit to the
  caller; a contract unable to operate because it lacks the tokens it needs;
  unbounded gas use or gas theft.
- **Low**: the contract fails to deliver the returns it promises without losing
  value.
- **Informational**: no value or promised behaviour at risk: wrong events or views,
  best practice, style.

## Trigger

- **Reachable**: any party can start it in normal use, it happens on its own, or it
  needs a reachable state, timing, market move or allowed configuration.
- **Remote**: needs conditions no party controls, or a trusted role acting against
  its documented role.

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
5. Derive each ledger severity from the class and trigger its evidence supports,
   never from the author's first rank; quoted lines or measured numbers move a cell,
   opinions do not.
6. Without a cited, quoted line for both the impact and the trigger, rank no higher
   than Medium.
7. Name the cell in plain words, no backticks around it: Immunefi Critical impact x
   Remote trigger = High. Evidence still quotes code in backticks after its path:line.

<!-- Own: judged arm of the hive-rs playbook; impact classes restated from the public Immunefi Vulnerability Severity Classification System v2.3 (smart contracts); the one-step trigger reduction and the Informational row are our own. -->
