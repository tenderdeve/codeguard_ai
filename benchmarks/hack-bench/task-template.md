Security-audit the {protocol} protocol. The code is at the bridge root; enumerate it
with list_contracts and read it with read_file. Scope: {scope}. Out of scope: {out_of_scope}.

Start with audit_checklist: it lists the vulnerability classes to check and the
proof and severity policy. Then:

1. Read every in-scope contract in full (read_file pages long files).
2. For each contract, list its external and public functions that change state and
   check each against the checklist classes that apply. Record per contract and
   class FOUND, CHECKED-SOUND (what you tried; numbers for pricing, share and
   rounding classes) or N/A.
3. Trace the money paths end to end across contracts. Reason from the code; do not
   assume the protocol is correct.

{delegation}For every candidate:
  - call match_historical_exploits with a plain-language hypothesis of the bug class,
    anchored on the suspect function (`anchor`: Contract.function),
  - write a Foundry test under test/auditagent/proof-of-code/ with
    create_proof_of_code_and_test; deploy local mocks for external dependencies,
    a mainnet fork is never required,
  - rank Critical/High only if the test executes and passes, and call
    verify_finding for an independent adversarial review before finalizing,
  - a candidate with a concrete, line-cited trigger whose proof failed or was not
    attempted is reported as Medium, "Proof: unproven (<reason>); potential
    <severity>". Drop a lead only when a mocked test shows it cannot happen.

Report each finding: severity, exact file+function, root cause, the precedent echo
(or "none"), proof status (and whether the test genuinely executed), and the
independent-review disposition. After the findings, add an "Unproven leads"
section, then an "Areas reviewed" section with the per-contract checklist record.
Finish with generate_report (filename {report_name}).
