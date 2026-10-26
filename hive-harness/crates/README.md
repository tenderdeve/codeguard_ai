# hive (Rust port)

The Python prototype under `hive/` is the spec; it stays in place until the port
reaches parity.

## Ported

| Crate | From | Notes |
|---|---|---|
| `hive-acp` | `hive/acp.py` | Hand-rolled ACP client on tokio. Agent runs in its own process group; close, drop and a timed-out turn kill the whole tree. Timeout sends `session/cancel` and waits `cancel_grace`; a seat that ends the turn stays usable, one that does not is killed. Frame log redacts `Authorization`/`Bearer` values and secret-looking keys. API keys scrubbed from the env, including per-seat overrides. |
| `hive-room` | `hive/room.py` | Room served over streamable HTTP MCP via `rmcp` (stateless, JSON responses). Same tools and paging. Fixes: the brief stays visible in the blind round (visibility is by kind); `answer`/`pass` clear only the objections named by `re`, or else those from seats in `to`; seats cannot post `brief`/`system`/`host` kinds; every read is one lock acquisition. |
| `hive-fake-agent` | — | Scripted ACP agent for tests (echo, hang, grandchild, permission, room calls, env, stderr). `HIVE_FAKE_SCRIPT=<rules.json>` answers plain prompts by substring rules, so a whole playbook can run on fake seats. |
| `hive-core` | `hive/conductor.py` | Generic episode engine driven by a `hive.playbook/1` TOML file. Nothing task-specific in code: roles, prompts, ledger fields and rank order are playbook data. |
| `hive-cli` | `run_episode.py` | The `hive` binary: `validate`, `dry-run`, `run`. |

## Playbooks

A playbook declares seats (agent preset `claude`/`codex` or any ACP `command`,
model + `fallback_model`, card text or `card_file`, env, extra MCP servers, session
`_meta`, per-role timeouts), prompt templates (`{var}`, `{a.b.$seat}`, `{var|fallback}`;
JSON examples need no escaping) and an ordered list of phases. Settings resolve
`[defaults]` -> `[roles.<role>]` -> the seat.

| Phase | Does | Python counterpart |
|---|---|---|
| `prompt` | one turn for the selected seats; `capture` stores the reply (JSON when it holds an object), `post` posts it to the room | `Episode.plan` |
| `blind` | seats work in a blind room round; `reveal = auto` opens it when all have posted, `manual` after all turns; `followups` are extra turns before the reveal | blind round + `coverage_text` |
| `round` | every selected seat gets one turn, `width` bounds concurrency, `role_prompts` per role, `min_seats` | cross-review + skeptic |
| `discuss` | a host picks speakers each tick (JSON `next`/`instructions`/`stop`); seats with open objections are forced in and stop is refused while any are open; two bad host replies fall back to round robin | `Episode.discuss` |
| `ledger` | a seat emits a JSON list under `key`; parsed with a raw-decode scan, entries checked for `required` fields and duplicate ids, sorted by `rank_field`/`rank_order`; one repair prompt if nothing parses | `LEDGER` |
| `report` | a seat writes the final artifact (`output`); `ledger_prompt` is appended when the ledger has entries | `LEAD_REPORT` + `LEDGER_RULE` |
| `check` | every ledger id must appear in the report (after `section`); rejections need evidence; demotions below the ledger rank need evidence when `support_field` names `min_support`+ seats; one fix prompt on gaps. Evidence is a quote (backticks or double quotes), a `file:line`, or a room seq (`#N`, `seq N`); a bare number no longer counts | `ledger_gaps` + `LEDGER_FIX` |

Every turn goes through one wrapper: per-seat timeout -> `session/cancel` -> one
wrap-up prompt with its own timeout. A seat that ignores the cancel is killed and
later turns skip it; nothing aborts the episode. A refusal is retried once on the
fallback model. Objections against a lost seat do not hold up the discussion; a
report or check whose seat is lost is marked `empty`/`gaps_left` with a `warning`
event. `{since}` is where the room stood when the seat's last turn began.

Validation also bounds every timeout and grace period (finite, > 0, at most a
week), rejects phase `output` names that would overwrite `run.json`,
`events.jsonl`, `timeline.json`, `room.jsonl`, `acp-*.jsonl` or another phase's
output, and warns about a `card_file` outside the playbook directory. Agent argv
in records and session `_meta` in dry runs are redacted.

Examples: `examples/review.toml` (independent review, challenge, discussion, judge)
and `examples/episode.toml` (the Python episode shape in neutral wording).

## Run

    cargo run -p hive-cli -- validate examples/review.toml
    cargo run -p hive-cli -- dry-run examples/review.toml
    cargo run -p hive-cli -- run examples/review.toml --workspace <dir> [--brief "..."] [--var k=v] [--out runs/]

A run directory (`<out>/<UTC stamp>-<name>/`) holds `room.jsonl`, `events.jsonl`
(`{v, ts, t, phase, seat, event, fields}`), `timeline.json`, `acp-<seat>.jsonl`,
the ledger and report files, and `run.json` (playbook sha256, harness git rev,
start/end, per-seat turns/timeouts/cost, `report_chars`, stop reason `completed`,
`interrupted` or `error`, including a panic). The directory name carries a random
suffix, and a non-empty `--run-dir` is refused. SIGINT, SIGTERM, SIGHUP or SIGQUIT
cancels every seat, kills its process group, closes the running phase as
`interrupted` and still writes `run.json`; a second signal kills the seats without
waiting for them. Exit code 130.

`cargo test --workspace` runs everything with no agent CLI, login or network.
Live checks: `cargo test -p hive-fake-agent --test live -- --ignored` (Claude seats).

## Known gaps

Found in review, deliberately left for later:

- **Seq gaps leak hidden-post counts in the blind round.** Seqs are global, so a blind
  seat that sees seq 4 then seq 7 knows two hidden events landed in between.
- **Objections to blind seats stay invisible until reveal.** An `object` addressed to a
  seat that is still blind is hidden from it like any other peer post, so it cannot
  answer until the round opens.
- **External cancel while a prompt is in flight.** `Seat::prompt` takes `&mut self`, so
  another task cannot call `cancel()` on the same seat mid-turn; only the prompt's own
  timeout cancels. On Ctrl-C the conductor drops the in-flight turn, then cancels and
  closes the seat.
- **Not ported from the Python episode:** the bench-only pieces (`hive/bench.py`:
  incident export, bridge, grading). The Python refusal retry hard-codes "sonnet";
  here it uses the seat's `fallback_model`. TOML has no null, so a `_meta` value
  that must be JSON `null` (e.g. `extraArgs.strict-mcp-config`) cannot be written yet.

## Next

1. `hive serve-mcp`: expose the room and runs to an outside client (desk plug-in)
2. resume / replay a run from `events.jsonl` and `room.jsonl`
3. Codex live check of a playbook seat (`agent = "codex"`)
4. bench pack (`hive/bench.py`) as an external playbook plus cards
