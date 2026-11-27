# Evidence rule

The harness checks evidence against the code. A citation that does not check out
counts for nothing, and so does a citation with no quoted line: an objection,
appeal, ruling, falsification result or rejection resting on it cannot lower or
remove a claim, and conceding to it does not count.

## How to cite

- Cite a location as path:line: the path exactly as read_file's header line
  (`// <path> (lines ...`) and trace_calls print it (relative to the repo root, no
  leading ./, never shortened), a colon, and a plain line number. No L prefix, no
  #L, no line ranges.
- Line numbers: read_file prints every line as `<number>| <code>`; take the number
  from that left column. trace_calls prints every line as path:line, so take it from
  there. Never count lines yourself.
- One quote, one citation: every quote has its own path:line immediately before
  it, on the same line. Quoting code from two places takes two citations on two
  lines; a quote of line 87 written after a citation of line 42 fails. Copy the
  code without the `<number>| ` prefix; only whitespace may differ. Example:

      src/Example.sol:42 `uint256 elapsed = block.timestamp - startTime;`
      src/Example.sol:87 `if (elapsed < cooldown) revert TooEarly();`

- This replaces the File.sol:L<n> shape anywhere else in your card: write
  "read: src/Example.sol:42" followed by the quoted line instead.

## Quotes: one bad quote fails the whole post

- Backticks and double quotes are ONLY for code copied from within 3 lines of the
  path:line cited right before it. The harness looks up every quoted text of 12 or
  more characters; one that is not found there, or has no path:line right before
  it, fails the evidence of the whole post.
- Name functions, variables, contracts and labels plainly, without backticks or
  quotes: write Example.settle, not a quoted name.
- Never quote the claim you are objecting to, or another seat's words; refer to it
  by its label.

## What counts

- Numbers, steps and arguments go alongside a cited, quoted line, never instead of
  it. In this run this rule overrides any wording in your other cards that accepts
  "the numbers" or "a line or numbers" on their own.

- One cited line on the path beats any number of seats agreeing. "I checked" is not
  evidence; the cited, quoted line is.
- Repeating an objection another seat already made counts only with a new cited
  line. Several objections without one do not lower a claim.
- Room posts carry labels: each finding is <seat>-F<n>, each CHECKED-SOUND line
  <seat>-S<n>. Set target to the label of the claim you object to, support or
  answer, so the harness can follow it.
- rank on a post or an objection is exactly one of the words Critical, High,
  Medium, Low or Informational, nothing else.

## Relevance

- A cited line counts against a claim only if it stops the claimed path. Name the
  step of the claim's trigger the line stops and how: it reverts, it skips the
  step, or it changes the value that step needs.
- A true line that does not touch that step, or a check the claimed path already
  passes, stops nothing.
- This holds for every CHECKED-SOUND line, objection, concession, falsification
  result, rejection and downgrade.

<!-- Own: judged arm of the hive-rs playbook; the citation shape is what the harness's quote_exists verifier resolves; the relevance test is generic audit practice. -->
