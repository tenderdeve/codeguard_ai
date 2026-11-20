# Severity rubric

Rank every claim from its impact and its likelihood, by the cells below. Use it for
every `rank` you post and every severity you assign, change or rule on.

## Impact

- **High**: direct loss or theft of user or protocol funds; funds frozen for good;
  insolvency or bad debt left with the protocol or its users.
- **Medium**: loss that needs realistic external conditions, or that is bounded per
  call but repeatable; funds frozen for a time; a configured risk limit, cap or
  invariant the protocol relies on can be exceeded; griefing that costs users value.
- **Low**: no value at risk: wrong events or views, best practice, informational.

## Likelihood

- **High**: any party can start it in normal use, or it happens on its own.
- **Medium**: needs a reachable state, timing, market move or allowed configuration.
- **Low**: needs conditions no party controls, or a trusted role acting dishonestly.

| Impact \ Likelihood | High | Medium | Low |
|---|---|---|---|
| High | Critical | High | Medium |
| Medium | High | Medium | Low |
| Low | Low | Low | Informational |

## Rules

1. Repeatable small losses add up: rate the cumulative amount a party can reach by
   repeating the call or loop, not one call.
2. Exceeding a configured risk limit counts at that limit's impact: what the limit
   guards is what is at risk.
3. Users losing value counts even when no one profits. "The caller cannot profit in
   one transaction" lowers nothing when users or the protocol lose value.
4. A trusted role lowers severity only when the role is trusted by design and
   acting honestly is enough to avoid the harm. A trusted role making a routine,
   allowed configuration that triggers the harm lowers nothing.
5. An unproven claim with a cited trigger keeps its cell; numbers or a quoted line
   move it, opinions do not.
6. Name the cell whenever you assign, change or rule on a severity, in plain words
   without backticks or quotes: rubric High impact x Medium likelihood = High.

<!-- Own: judged arm of the hive-rs playbook; generic impact x likelihood categorization in the style of public smart-contract contest judging criteria. -->
