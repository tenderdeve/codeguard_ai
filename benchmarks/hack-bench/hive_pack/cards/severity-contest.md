# Severity: public contest definitions

Rank every claim by the definitions below, from two public smart-contract audit
contest platforms. Use them for every `rank` you post and every severity you
assign or change.

## Code4rena, severity categorization (quoted)

"Where assets refer to funds, NFTs, data, authorization, and any information
intended to be private or confidential:
- 3 — High: Assets can be stolen/lost/compromised directly (or indirectly if there
  is a valid attack path that does not have hand-wavy hypotheticals).
- 2 — Medium: Assets not at direct risk, but the function of the protocol or its
  availability could be impacted, or leak value with a hypothetical attack path
  with stated assumptions, but external requirements."

"QA (Quality Assurance) Includes Low risk (e.g. assets are not at risk: state
handling, function incorrect as to spec, issues with comments) and
Governance/Centralization risk (including admin privileges)."

"All roles assigned by the system are expected to be trustworthy and to invoke the
relevant privileged functions of the system responsibly and in the best interest of
the protocol."

"Reckless admin mistakes are invalid. Assume calls are previewed."

"Any execution scenario involving privileged functions that can result in a
vulnerability if the function is used with reasonable assumptions may be classified
up to a medium severity level depending on likelihood and impact."

## Sherlock, criteria for issue validity (paraphrased)

- High: a direct loss of funds without extensive limitations of external
  conditions, significant to the affected party (users lose more than 1% and more
  than 10 USD of their principal or yield).
- Medium: a loss of funds that needs certain external conditions or specific
  states, or a highly constrained loss, relevant to the affected party (more than
  0.01% and more than 10 USD); or broken core contract functionality.
- A small loss that can be replayed indefinitely counts as the full loss it adds up
  to, and can be Medium or High depending on the constraints.
- Likelihood is not considered when judging severity.
- Internal protocol roles are trusted unless the contest says otherwise or a user
  can obtain the role without permission.

## This card's own rules (a synthesis, not platform rules)

1. Impact decides the level: High for a direct loss, or funds locked for good, with no
   extensive condition, Medium for a loss that needs specific states or conditions,
   is constrained, or breaks core functionality, Low when no value is at risk.
2. A claim with a Medium impact is not ranked Low because its trigger seems rare.
3. A trusted role acting maliciously or recklessly is Low at most.
4. A harm that needs the user to enter wrong input is Low at most.
5. Use exactly one of the words Critical, High, Medium, Low or Informational.
   Critical is a High impact that any party can start at will with no condition.
   When you give a rubric, name the definition in plain words, for example:
   Sherlock medium, loss with specific states.

<!-- Quoted: Code4rena docs, "Severity classifications" (docs.code4rena.com/competitions/severity-categorization, checked 2026-11-23). Paraphrased: Sherlock "Criteria for Issue Validity" IV, V and the trusted-roles note (docs.sherlock.xyz, 2025 version; the live page could not be read to verify the wording). Own rules 1-5: generic synthesis (hunt arm only). -->
