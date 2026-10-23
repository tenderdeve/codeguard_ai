Security-audit the {protocol} protocol. The code is at the bridge root; enumerate it
with list_contracts and read it with read_file. Scope: {scope}. Out of scope: {out_of_scope}.

Find the real, high-value vulnerabilities — access control, accounting, oracle and
pricing, solvency/liquidation, and arithmetic bugs that let value be extracted or
the protocol's accounting be corrupted. Trace the money paths end to end. Reason
from the code; do not assume the protocol is correct.

Split the work across the desk with board cards: use spawn_task to open one card per
work package, assigned to a teammate — precedent_analyst for the historical-exploit
pass, reviewer for code review of a disjoint set of contracts (several cards, together
covering every in-scope contract), verifier for writing and running proofs of the
candidates that come back. Cards start automatically once opened. Review each card's
result when it returns, and route every critical/high/medium candidate to the verifier.

For any critical/high candidate:
  - call match_historical_exploits with a plain-language hypothesis of the bug class,
  - write a Foundry test under test/auditagent/proof-of-code/ with
    create_proof_of_code_and_test that demonstrates the bug, and only rank it
    Critical/High if the test actually executes and passes,
  - before finalizing, call verify_finding for an independent adversarial review and
    report its final_disposition.

Report each finding: severity, exact file+function, root cause, the precedent echo
(or "none"), proof status (and whether the test genuinely executed), and the
independent-review disposition. Be honest about anything you could not prove.
Finish with generate_report (filename {report_name}).
