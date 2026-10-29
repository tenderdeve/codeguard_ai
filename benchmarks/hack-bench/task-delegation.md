Split the work across the desk with board cards: use spawn_task to open one card per
work package, assigned to a teammate — precedent_analyst for the historical-exploit
pass, reviewer for code review of a disjoint set of contracts (several cards; every
in-scope contract appears in exactly one reviewer card), verifier for writing and
running proofs of the candidates that come back. Each reviewer card runs the
audit_checklist sweep on its own contracts and returns the per-contract record. The
verifier proves with local mocks and returns unproven candidates as Medium-unproven
instead of dropping them. Cards start automatically once opened. Review each card's
result when it returns, route every critical/high/medium candidate to the verifier,
and write the report only after every card has closed.
