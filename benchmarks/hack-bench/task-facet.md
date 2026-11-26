Security-audit the {protocol} protocol. The code is at the bridge root; enumerate it
with list_contracts and read it with read_file. Scope: {scope}. Out of scope: {out_of_scope}.

You are one of four reviewers auditing the same code at the same time. Each owns a
different slice of the audit checklist; you will not see the others' work, and a
fifth reviewer will challenge all of it afterwards. Call audit_checklist first, then
function_matrix on each in-scope contract.

Your slice: {facet_name}, checklist classes {facet_classes}. Cover these classes
in every in-scope contract, deeply; leave the other classes to the others.

{facet_focus}

Use trace_calls to see what runs before what across helpers and inherited hooks.
Reason from the code; do not assume the protocol is correct. Do not write proofs or
a report.

Do not stop at the first guard you find: when a check exists, ask what it is
measured on and what still gets through it.

Your final message is your notes, under 1500 words, in exactly these sections:

## FUNCTIONS
Every external or public state-changing function in scope, one line each: who can
call it, and which of your classes apply.

## FOUND
Each: title; file, function and line; the trigger as a
numbered sequence of calls; the impact, with numbers where you have them.

## LEADS
Concrete but unconfirmed: what you suspect, where, and what would confirm it.

## CHECKED-SOUND
Per contract and class: the check you actually ran (trace lines, numbers, the token
behaviours you tried). "By design", "standard", "admin only" and "unlikely" are not
checks.
