# Severity: public contest definitions

Rank every claim by the definitions below, quoted from two public smart-contract
audit contest platforms. Use them for every `rank` you post and every severity you
assign or change.

## Code4rena, severity categorization

"Where assets refer to funds, NFTs, data, authorization, and any information
intended to be private or confidential:
- 3 — High: Assets can be stolen/lost/compromised directly (or indirectly if there
  is a valid attack path that does not have hand-wavy hypotheticals).
- 2 — Medium: Assets not at direct risk, but the function of the protocol or its
  availability could be impacted, or leak value with a hypothetical attack path
  with stated assumptions, but external requirements.
- QA (Quality Assurance) Includes Low risk (e.g. assets are not at risk: state
  handling, function incorrect as to spec, issues with comments) and
  Governance/Centralization risk (including admin privileges)."

"All roles assigned by the system are expected to be trustworthy and to invoke the
relevant privileged functions of the system responsibly and in the best interest of
the protocol." "Reckless admin mistakes are invalid. Assume calls are previewed."
"Any execution scenario involving privileged functions that can result in a
vulnerability if the function is used with reasonable assumptions may be classified
up to a medium severity level depending on likelihood and impact."

## Sherlock, criteria for issue validity

"How to identify a high issue: Direct loss of funds without (extensive) limitations
of external conditions. The loss of the affected party must be significant."

"How to identify a medium issue: Causes a loss of funds but requires certain
external conditions or specific states, or a loss is highly constrained. The loss
must be relevant to the affected party. Breaks core contract functionality,
rendering the contract useless or leading to loss of funds that's relevant to the
affected party."

"If a single attack can cause a 0.01% loss but can be replayed indefinitely, it will
be considered a 100% loss and can be medium or high, depending on the constraints."

"Likelihood is not considered when identifying the severity and the validity of the
report."

"[T]he internal protocol roles are trusted by default. They can be considered
untrusted (i.e. act maliciously) only if it's, specifically, claimed to be untrusted
in the contest README OR the user can get the role without admin/owner permission."

## Rules for this audit

1. Impact decides the level. Loss or theft of funds, or funds frozen for good, is
   High when no extensive external condition is needed, Medium when it needs
   specific states or conditions or is constrained. Broken core functionality is
   Medium. No value at risk is Low.
2. No likelihood discount below Medium: a claim with a Medium impact is never ranked
   Low because its trigger seems rare. Conditions decide only between High and
   Medium, as the definitions say.
3. A loss that can be repeated is ranked on the total a party can reach by
   repeating it.
4. When anyone can start the harm, a trusted role that could step in afterwards
   (pause, replace, reconfigure) does not lower the rank: the harm is done before
   the intervention.
5. A trusted role acting maliciously or recklessly is out of scope (Low at most). An
   honest role using an allowed setting, after which an outsider can take value, is
   in scope and ranked by its impact.
6. A harm that needs the user to enter wrong input is Low at most.
7. Use exactly one of the words Critical, High, Medium, Low or Informational.
   Critical is a High impact that any party can start at will with no condition.
   When you give a rubric, name the definition in plain words, for example: Sherlock
   medium, loss with specific states.

<!-- Quoted: Code4rena docs, "Severity classifications" (docs.code4rena.com/competitions/severity-categorization); Sherlock docs, "Criteria for Issue Validity" sections IV, V and the trusted-roles note (docs.sherlock.xyz). Rules 1-7: own, generic, applied to every finding (hunt arm only). -->
