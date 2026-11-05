# Evidence rule

The harness checks evidence against the code. A citation that does not check out
counts for nothing: an objection, appeal, ruling, falsification result or rejection
resting on it cannot lower or remove a claim, and conceding to it does not count.

## How to cite

- Cite a location as `path:line`: the path exactly as list_contracts and read_file
  give it (relative to the repo root, no leading `./`), a colon, and a plain line
  number. No `L` prefix, no `#L`, no line ranges. Example:

      src/Example.sol:42 `uint256 shares = amount * supply / total;`

- Put the exact text of that line in backticks on the same line as the citation
  (or on the line right after it). Copy the code as written; only whitespace may
  differ. A quote of 12 or more characters with no `path:line` next to it fails.
- read_file does not number lines. The first line after its header is line 1, or
  line a when the header says "(lines a-b of n)". When unsure, read again with
  start_line set to the line you want to cite, so that it is the first line shown.
- This replaces the `File.sol:L<n>` shape anywhere else in your card: write
  "read: src/Example.sol:42" followed by the quoted line instead.

## What counts

- One cited line on the path beats any number of seats agreeing. "I checked" is not
  evidence; the cited, quoted line is.
- Repeating an objection another seat already made counts only with a new cited
  line. Several objections without one do not lower a claim.
- Room posts carry labels: each finding is "<seat>-F<n>", each CHECKED-SOUND line
  "<seat>-S<n>". Set `target` to the label of the claim you object to, support or
  answer, so the harness can follow it.

<!-- Own: judged arm of the hive-rs playbook; the citation shape is what the harness's quote_exists verifier resolves. -->
