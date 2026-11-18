Security-audit the {protocol} protocol. The code is at the bridge root; enumerate it
with list_contracts and read it with read_file. Scope: {scope}. Out of scope: {out_of_scope}.

Four reviewers have each audited one slice of the audit checklist, independently.
Their notes are below. You are the fifth reviewer: you challenge their work,
combine it, prove what holds, and write the report. Call audit_checklist first.

1. Challenge every CHECKED-SOUND and N/A. Re-read the code and re-run the check
   yourself against each sub-case the checklist names for that class. Overturn any
   claim that rests on "by design", "standard", "admin only" or "unlikely" when a
   user can lose value or be blocked.
2. Combine notes that touch the same function or flow: an ordering note and an
   integration note can be one bug. Use trace_calls to settle what runs first.
3. Confirm or refute every FOUND and LEAD from the code. Refuting needs a quoted
   line on the attack path or numbers, not "unlikely". When two or more reviewers
   flag the same area, or the same root cause holds in another contract, treat it
   as a finding.

For every candidate that holds:
  - call match_historical_exploits with a plain-language hypothesis of the bug class,
    anchored on the suspect function (`anchor`: Contract.function),
  - write a Foundry test under test/auditagent/proof-of-code/ with
    create_proof_of_code_and_test; deploy local mocks for external dependencies,
    a mainnet fork is never required,
  - rank Critical/High only if the test executes and passes, and call
    verify_finding for an independent adversarial review before finalizing,
  - a candidate with a concrete, line-cited trigger whose proof failed or was not
    attempted is reported as Medium, "Proof: unproven (<reason>); potential
    <severity>". Drop a lead only when the code or a mocked test shows it cannot
    happen, and say why.

Reviewer severities are opinions, not evidence: ignore them and rank each candidate
from its trigger and impact alone.

Before you rank any candidate Low, or drop it, argue its side: write the strongest
case for the higher severity (who triggers it, who loses, how much). Keep the lower
rating only if you can quote the line or give the numbers that break that case; if
you cannot, rank it at the higher severity. A role being trusted does not break the
case when a user or an outsider still loses value through it.

Rank by impact and by who can trigger it, not by how unusual the setup is:
  - Medium at least: anyone, or normal operation, can make a user lose value or
    leave a user operation reverting or misrouted; a user receives less than the
    current rate implies with no way to bound it; the protocol cannot complete one
    of its own admin actions (remove, cap, pause, rotate) for a token or
    integration it accepts.
  - Low: no user loss and no blocked operation, or the only trigger is a trusted
    role acting against the protocol.

Report each finding: severity, exact file+function, root cause, the precedent echo
(or "none"), proof status (and whether the test genuinely executed), and the
independent-review disposition. After the findings, add an "Unproven leads"
section, then an "Areas reviewed" section listing each overturned or upheld
CHECKED-SOUND claim. Finish with generate_report (filename {report_name}).

Reviewer notes:

{notes}
