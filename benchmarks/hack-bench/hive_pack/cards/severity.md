# Severity rubric

Rank every claim from its impact and its likelihood, by the cells below. Use it for
every `rank` you post and every severity you assign, change or rule on.

## Impact

- **High**: direct loss or theft of user or protocol funds; funds frozen for good;
  insolvency or bad debt left with the protocol or its users.
- **Medium**: loss that needs realistic external conditions, or that is bounded per
  call but repeatable; funds frozen for a time; an invariant violation with a
  concrete loss path; griefing that costs users value.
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
2. Breaking a documented invariant or cap is rated by the loss it permits, not by
   the cap itself.
3. Users losing value counts even when no one profits. "The caller cannot profit in
   one transaction" lowers nothing when users or the protocol lose value.
4. A trusted role lowers severity when honest, documented use avoids the harm.
5. An unproven claim with a cited trigger keeps its cell; numbers or a quoted line
   move it, opinions do not.
6. Without a cited, quoted line for both the impact and the trigger, rank no higher
   than Medium.
7. Name the cell whenever you assign, change or rule on a severity, in plain words
   without backticks or quotes: rubric High impact x Medium likelihood = High.

<!-- Own: judged arm of the hive-rs playbook; generic impact x likelihood categorization in the style of public smart-contract contest judging criteria. -->
