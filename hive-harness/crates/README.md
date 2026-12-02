# hive (Rust port)

The Python prototype under `hive/` is the spec; it stays in place until the port
reaches parity.

## Ported

| Crate | From | Notes |
|---|---|---|
| `hive-acp` | `hive/acp.py` | Hand-rolled ACP client on tokio. Agent runs in its own process group; close, drop and a timed-out turn kill the whole tree. Timeout sends `session/cancel` and waits `cancel_grace`; a seat that ends the turn stays usable, one that does not is killed. Frame log redacts `Authorization`/`Bearer` values and secret-looking keys. API keys and `HIVE_SERVE_TOKEN` scrubbed from the env, including per-seat overrides. Permission requests are answered by policy (`allow`, `reject`, `cancel`, or `workspace`: only paths inside the workspace) and each decision is recorded. |
| `hive-room` | `hive/room.py` | Room served over streamable HTTP MCP via `rmcp` (stateless, JSON responses). Same tools and paging. Fixes: the brief stays visible in the blind round (visibility is by kind); `answer`/`pass` clear only the objections named by `re`, or else those from seats in `to`; seats cannot post `brief`/`system`/`host` kinds; every read is one lock acquisition. |
| `hive-fake-agent` | — | Scripted ACP agent for tests (echo, hang, grandchild, permission, room calls, env, stderr). `HIVE_FAKE_SCRIPT=<rules.json>` answers plain prompts by substring rules, so a whole playbook can run on fake seats. |
| `hive-core` | `hive/conductor.py` | Generic episode engine driven by a `hive.playbook/1` TOML file. Nothing task-specific in code: roles, prompts, ledger fields and rank order are playbook data. |
| `hive-cli` | `run_episode.py` | The `hive` binary: `validate`, `dry-run`, `run`, `resume`, `replay`, `serve-mcp`. |
| `hive-serve` | — | MCP server behind `hive serve-mcp`: an outside client lists playbooks and starts, watches cancels, resumes and replays runs. Its own crate so `hive-cli` stays an argument parser and the server can be tested in-process. |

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
| `appeal` | ledger entries ranked below their author's claim or rejected (or `select`) go back to their author (or the first of `seat`/`seats`/`roles`) with `{entries}`; replies `{"appeals": [{id, rank, evidence}]}`; the `judge` seat gets `{appeals}` and replies `{"rulings": [{id, decision: keep\|restore\|other, rank, evidence}]}`; later prompts get `{appeals}` | — |
| `falsify` | the `select`ed entries go to every selected seat except their author with `{entries}`; replies `{"results": [{id, outcome: broken\|held\|unclear, evidence}]}`; a break counts only with evidence that passes the verifiers, a hold only with at least `form` evidence (under `quote_required`, evidence that passes the verifiers); held entries are marked `survived_falsification`, broken ones `broken`, then `on_broken`: `flag` (default) leaves them, `lower` moves one rank down (or to `broken_rank` if that is lower; never up), `set` sets `broken_rank` (may raise) and/or `broken_status` | — |
| `judge` | one seat rules on every disputed entry (an objection or a rank change; or `select`) with `{entries}`, never on entries it wrote, and may not be the report writer; same rulings JSON; `apply = false` makes rulings advisory (recorded with `advisory: true`, ledger untouched); later prompts get `{rulings}` | — |
| `report` | a seat writes the final artifact (`output`); `ledger_prompt` is appended when the ledger has entries | `LEAD_REPORT` + `LEDGER_RULE` |
| `check` | every ledger id must appear in the report (after `section`); rejections need evidence; demotions below the ledger rank need evidence when `support_field` names `min_support`+ seats (any demotion under `rules.rank_floor`); one fix prompt on gaps. Evidence must pass the `[rules]` verifiers (default `form`: a quote in backticks or double quotes, a `file:line`, or a room seq `#N`/`seq N`; a bare number does not count) | `ledger_gaps` + `LEDGER_FIX` |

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

`permission` (defaults, role or seat) sets how the harness answers the agent's
`session/request_permission`:

| Value | Answer |
|---|---|
| `allow` (default) | approve every request, as before |
| `reject` | reject every request |
| `workspace` | choose the exact `allow_once` option (never `allow_always`; reject when it is not offered) when every path the request names (`toolCall.locations[].path` and the path-like `rawInput` keys such as `file_path`, `path`, `new_path`) resolves inside the run workspace, symlinks followed and not-yet-existing files through their nearest existing parent, and no other string anywhere in `rawInput` (nested values, list items, object keys) is absolute, starts with `~` or has `..`; reject dangling links, commands (`rawInput.command`, kind `execute`), fetches and anything naming no path. The seat's own room tools are allowed without a path: a request whose tool is named exactly `mcp__room__<room tool>` (`_meta.claudeCode.toolName` when the agent sends it, else the title), which is how Claude Code names them; an agent that names MCP tools differently gets them rejected |

`allow` stays the default because `workspace` rejects shell commands, which
playbooks that run checks or tests (such as `examples/episode.toml`) rely on.
Every answered request is an event `permission` with `tool` (title or kind),
`paths`, `decision` (`allow`/`reject`/`cancel`) and, for a workspace refusal, its
`reason`; event rows are redacted like the rest. Dry-run shows each seat's
`permission=`.

Limits of `workspace`: paths are checked when the request arrives, so a symlink
created afterwards, or a hard link to a file outside, is not caught. Seats share
the workspace, so a seat confined by `workspace` can still read what an `allow`
seat in the same run writes or links there.

This only governs requests the agent asks permission for. An agent's own
auto-approved tools (Claude Code reads files without asking, for example) are not
seen by the harness; restrict those in the agent's own config: for Claude Code,
`disallowedTools` passed through `meta` (as the examples do) or `permissions.deny`
rules such as `Read(~/**)` in the settings the agent loads:

    [roles.worker]
    permission = "workspace"
    meta = { claudeCode = { options = { disallowedTools = ["WebFetch", "Bash"] } } }

TOML has no null, so inside `meta` and `mcp` the string `"@null"` becomes JSON
`null` after the defaults -> role -> seat merge (so a seat can null out an inherited
value); `"@@null"` is the literal string `"@null"`. Validate and dry-run show the
result. Elsewhere (`env`, `vars`, prompts) `"@null"` stays a string.

    [roles.worker]
    meta = { claudeCode = { options = { extraArgs = { strict-mcp-config = "@null" } } } }

Variables come from `[vars]`, then `--var-file <file>` (TOML or JSON; values are
strings, tables, or flags and numbers kept as strings; on unix it must be a regular
file owned by you and unreadable by group and others, checked on the open handle, so
secrets never need the command line), then `--var k=v`. A table var serves per-seat lookups such as
`{facet.$seat}`. String values in `mcp` entries and `env` values are templates too,
rendered at seat launch from the globals, the seat's vars and `{name}`/`{role}`/`{model}`:

    mcp = [{ type = "http", name = "bridge", url = "{bridge_url}",
             headers = [{ name = "Authorization", value = "Bearer {bridge_token}" }] }]

An unknown variable there is a validation error. Values that run-time vars (var file,
`--var`, a serve client) put into any seat's `mcp` or `env` are secrets at any length:
all of them are registered before the first event and redacted inside string values
(never keys or numbers, so every row stays valid JSON; longest first) in every
`acp-*.jsonl`, `events.jsonl`, `run.json`, `room.jsonl`, the report and ledger files
and the run's error. Playbook `[vars]` are not secrets. Dry-run prints only mcp names and env keys.

`when = "flag"` on a seat or phase (also `"{flag}"`, `"!flag"`) keeps it only when the
variable is on (`true`, a non-zero number, or `true`/`yes`/`on`/`1`); a flag that names
no variable is a warning and reads as off. Dropped seats and phases are listed by
dry-run. A phase's `roles` may include roles whose seats are all off: they are skipped
(as are their `role_prompts`/`role_extra`), and prompts only off phases use do not
warn. It is an error when a phase ends up selecting no seat, names a seat that is
off, or names a role no seat has. `card_files = ["a.md", "b.md"]` joins files with a blank line in order; the
most specific layer that sets `card`, `card_files` or `card_file` wins, and `<!-- -->`
comments are stripped from every card before it is sent.

### Seat templates

A seat with `from` is a template: it becomes one seat per row of a list-of-tables
variable, all in the same room. `key` names the row field that names each seat
(a string or number; without `key` the seats are `<name>-1`, `<name>-2`, ...).
The row is `{item.<field>}` in that seat's prompts, wrap-up, `env` and `mcp`
templates and its card (where only `{item.*}` is filled in). Role, defaults,
`vars`, `when` and every other setting apply to each seat as written once.
Phases reach the seats through their role; naming the template in `seat`/`seats`
is an error.

    [vars]
    units = [{ name = "docs", path = "docs/" }, { name = "api", path = "src/api/" }]

    [[seats]]
    name = "unit"
    role = "worker"
    from = "units"
    key = "name"
    card = "You own {item.path}."

Validation refuses a missing or empty list, a row that is not a table or lacks
its `key` field, a duplicate key, a seat name taken by another seat, and an
`{item.<field>}` (without a `|fallback`) some row does not have. `validate`
reports how many seats came from templates; `dry-run` lists each with its row
(`item=units[1]`). Rows that come from run-time vars are secrets wherever they
reach `env` or `mcp`, like the vars themselves.

In `prompt`, `blind` and `round` phases a template seat whose turn times out or
whose agent dies gets a fresh session (a new agent process, no stored session)
and the same turns once more, after a `seat_rerun` event; lost again, its item
is `lost` (event `item_lost` with `from`, `index`, `key`). `run.json` holds
`items`, per template seat its `from`, `index`, `key`, `reruns` and `status`:
`covered` (it posted to the room), `empty` (it took turns and posted nothing),
`lost`, or `pending` (no turn yet). A seat gets one rerun per run, not per
phase: a lost item's seat is closed and later phases skip it. The rerun starts a
fresh session that does not remember earlier phases. Item state is not
checkpointed, so a resume starts every item over with no reruns used. A
template seat's card is a template, so `{{x}}` in it becomes `{x}`.

Examples: `examples/review.toml` (independent review, challenge, discussion, judge),
`examples/review-judged.toml` (the same with `[rules]`, appeal, falsify and an
arbiter), `examples/episode.toml` (the Python episode shape in neutral wording)
and `examples/fanout.toml` (one seat per unit of a work list, then a lead's summary).

### Judging

Multi-seat review has a failure mode: several seats pile objections on one item
without new evidence, its author concedes to volume, the ledger records the lower
rank, "checked, nothing there" claims go untested, and the final writer can demote
items without quoting anything. These knobs let a playbook counter it:

    [rules]
    verifiers = ["form", "quote_exists", "quote_required"]  # default ["form"]; also "location"
    quote_window = 3                                        # quote_exists: lines either side
    quote_max_bytes = 1048576                               # quote_exists: largest file read
    pile_on = true
    max_objections_per_target = 2
    concession_needs_evidence = true
    rank_floor = true

- **Verifiers** check evidence text. `form` (a quote, `file:line` or room seq) always
  runs, listed or not; alone it is the loose mode. `quote_exists` resolves every
  `file:line` inside the workspace (relative, no `..`, no symlink leading out, read
  through a reader capped at `quote_max_bytes`) and needs every quote of 12+
  non-space characters to have a `file:line` on its own line of text or the line
  before, and to appear (whitespace-squashed, multi-line allowed) within
  `quote_window` lines of it. An unanchored quote fails; shorter quotes are neither
  checked nor cited. A path that does not exist as cited (`Vault.sol:12`,
  `contracts/Vault.sol:12`) resolves to the one workspace file whose path ends with
  it component-wise and is cited under that full path; several matches fail with
  "matches N files; cite the full path". That search skips `.git`, `target` and
  symlinks, enters `node_modules` only for a path naming it or starting with `@`,
  visits at most 20 000 files and directories (past that, no partial path resolves)
  and is built once per run. Paths may contain `@` and `+`. `Makefile:2`-style
  names count when they resolve to one file;
  `example.com:8080` is a host. Under `quote_exists` only checked-and-found
  citations count as cites (and so as new evidence for pile-on). `location` needs at
  least one `file:line`. `quote_required` (needs `quote_exists`) passes evidence only
  when it carries at least one anchored quote that `quote_exists` checked and found;
  a bare `file:line` or `#seq` fails with "no checked quote". Objections, appeals,
  rulings, falsification results and the check phase's rejections and demotions all
  go through the same set.
- **Room**: `room_post` takes `target` (an item label, or `#seq` of the post that
  made it, resolved to that post's target), `rank` (claimed on a post, proposed on
  an object) and `concede` (on an answer). Every event records its `phase` and every
  objection its `evidence`. With `pile_on`, a cap or `concession_needs_evidence`, an
  objection must name its target (`target`, or `re` pointing at the claim) or the
  tool refuses it. An objection with fresh verified evidence always counts. Otherwise,
  past `max_objections_per_target` counted objections from one seat it is marked
  `pile_on`, and with `pile_on` so is any later objection to a target that already
  has one. Marked objections stay readable but are never pending. A conceding answer
  records which objections it gave in to and whether any carried verified evidence;
  that depends only on their evidence, not on marking or arrival order, so
  unevidenced objections never make a concession count.
- **Ledger history**: the ledger phase can name `author_field` (default `author`),
  `source_field` (room labels or `#seq`s the entry came from), `status_field` and
  `reject_values` (and `restored_status`, default `"restored"`, the status a lifted
  rejection gets). Authors match seats in any case and are normalised to the seat
  name. Every entry then carries `history` (initial rank from its author's room
  claim; else `initial_<rank_field>` if the ledger seat states one in the rank
  order, `source: "ledger_stated"`; else the ledger's value; each objection with
  proposed rank, evidence,
  `evidence_ok` and `pile_on`; concessions; the ledger's change; appeals, rulings,
  falsification; `final`) and `marks` (always the harness's own; `history`/`marks`
  may not be used as any ledger field name). With `[rules]` or a `source_field`,
  `{ledger}` shows history for disputed entries; otherwise it looks as it did before.
  With `concession_needs_evidence`, an entry whose author conceded only to
  unevidenced objections is marked `conceded_without_evidence` and, unless some
  objection on it carried verified evidence, keeps its initial rank (a
  `rank_restored` event).
- **Room accounting**: `account_room = true` on a ledger phase (needs `source_field`
  and a `fix_prompt`) makes every room claim, the first `post` naming a `target`,
  reach the ledger: as a source of an entry (a label or `#seq`), or in a `dropped`
  list in the ledger reply, `[{<source_field>: "A-1", reason: "..."}]`, whose
  `reason` passes the `[rules]` verifiers. Posts without a target are not claims.
  Each claim left out is a gap (event `account`); the ledger seat gets `fix_prompt`
  once with `{gaps}`, its entries are merged in by id and its drops added (event
  `reaccount`). The phase ends `ok`, `fixed` or `gaps_left`; gaps never fail the
  run. An entry whose sources name more than one claim is marked `merged` (event
  `merged`); nothing else changes. Off by default.
- **Rank floor**: with `rank_floor`, the check phase treats the ledger rank (after
  appeals, falsification and rulings) as a floor: ranking an entry lower in the
  report without verified evidence is a gap and gets the fix prompt. The rank is read
  after `->`; a kept line with no known rank is a gap. Only the ledger's ids are
  blanked from accounting lines, never text inside quotes or `name:N` tokens.
- `select` (appeal, falsify, judge) picks entries matching any of `ranks`,
  `field` + `values`, `lowered`, `rejected`, `disputed`.

A ruling `keep` changes nothing; `restore` returns the entry to its initial rank
(lifting a rejection) and needs verified evidence in the ruling or in the appeal it
answers;
`other` sets `rank` and needs verified evidence in the ruling. Refused rulings are
recorded with `applied: false` and a `problem`. An appeal counts once per entry, and
an appeal judge does not rule on entries it wrote. Repair prompts render with the
same `{entries}`/`{appeals}` as the turn they repair.

## Run

    cargo run -p hive-cli -- validate examples/review.toml
    cargo run -p hive-cli -- dry-run examples/review.toml
    cargo run -p hive-cli -- run examples/review.toml --workspace <dir> [--brief "..."] [--var k=v] [--var-file vars.toml] [--out runs/]
    cargo run -p hive-cli -- --version     # hive 0.1.0 (<git rev>[-dirty])

A run directory (`<out>/<UTC stamp>-<name>/`) holds `room.jsonl`, `events.jsonl`
(`{v, ts, t, phase, seat, event, fields}`), `timeline.json`, `acp-<seat>.jsonl`,
the ledger and report files, and `run.json` (playbook sha256, harness git rev,
start/end, per-seat turns/timeouts/cost, `report_chars`, stop reason `completed`,
`interrupted` or `error`, including a panic). The directory name carries a random
suffix, and a non-empty `--run-dir` is refused. SIGINT, SIGTERM, SIGHUP or SIGQUIT
cancels every seat, kills its process group, closes the running phase as
`interrupted` and still writes `run.json`; a second signal kills the seats without
waiting for them. Exit code 130. On unix the run directory is created mode 0700.

`run.json` is rewritten (atomically) after every turn and phase start, so it shows
turns, cost and the open phase while a run is going.

### Resume and replay

    cargo run -p hive-cli -- resume <run dir> [--var-file vars.toml] [--var k=v] [--playbook <path>]
    cargo run -p hive-cli -- replay <run dir> --from <phase id> --playbook <new.toml> [--var-file ...] [--out <dir>]

After `00-start.json` and each finished phase a run writes `state/<NN>-<phase>.json`
(atomic, mode 0600, redacted): the playbook hash and phases, workspace, brief, the
variables phases set, ledger, report, room, each seat's cursor, counts, cost and ACP
session id. Run-time vars are kept only as salted SHA-256 hashes; a low-entropy
value could still be brute-forced from a leaked checkpoint. A run, resume or replay
holds an exclusive lock on `state/.lock` for its life (released when its process
exits), so a second one on the same directory is refused.

`resume` refuses a playbook that is not byte-identical or run-time vars that are
missing, changed or new, then reruns the unfinished phase from scratch: the room
is rewound to the checkpoint (the old log is kept as `room.pre-resume-<n>.jsonl`),
events continue after a `resumed` event and `run.json` counts `resumes`. Seats get
their session back through `session/load` when the agent advertises it, else a
fresh one; either way the first prompt says which phase restarts and where the room
was rewound to. `replay` starts a new run from the checkpoint before `--from`; the
earlier phases must match by id and kind, and one whose settings or prompts changed
only gets a warning, since its stored results are reused as they are.

## Serve

    HIVE_SERVE_TOKEN=<at least 16 chars> cargo run -p hive-cli -- serve-mcp \
        --playbooks examples [--playbooks more/] [--out runs] [--workspace-root ~/work] \
        [--max-concurrent 1] [--port 8930] [--bind 127.0.0.1] [--allow-host name] \
        [--var-file server-vars.toml]

A streamable HTTP MCP endpoint at `http://127.0.0.1:8930/mcp` (stateless, JSON
responses). It will not start without a bearer token (`--token` or
`HIVE_SERVE_TOKEN`, 16+ characters; the variable is dropped from the process
environment once read and scrubbed from every seat's); a missing or wrong token
gets 401. rmcp's Host
check is on (loopback names plus each `--allow-host`) and so is the Origin check: a
request with an `Origin` header gets 403 unless it is listed with `--allow-origin`;
non-browser clients send none. `Bearer` matches in any case. Binding a non-loopback
address needs `--workspace-root`. A desk connects with:

    [[mcp_server]]
    name = "hive"
    type = "http"
    endpoint = "http://127.0.0.1:8930/mcp"
    headers = { Authorization = "Bearer <token>" }

or, as a `session/new.mcpServers` entry,
`{"type": "http", "name": "hive", "url": "http://127.0.0.1:8930/mcp", "headers": [{"name": "Authorization", "value": "Bearer <token>"}]}`.

| Tool | Arguments | Returns |
|---|---|---|
| `playbook_list` | — | JSON list: `name`, `path`, `description`, `seats`, `phases`, `valid` (or `error`) for every `*.toml` declaring `hive.playbook/1` under the roots, 3 levels deep |
| `playbook_validate` | `playbook` (name, or path under a root), `vars?` | `{name, path, seats, items, ok, errors, warnings}` with the vars bound and client-var rules applied; `items` counts the seats from templates |
| `run_start` | `playbook`, `workspace`, `brief?`, `vars?` (object: strings, flags, tables, lists of tables) | `{run_id, run_dir}`; the run goes on in the background |
| `run_status` | `run_id` | `running`, `stop_reason`, `error`, `current_phase`, `phases_done`, per-seat `turns`/`cost_usd`/`alive`/..., `total_cost_usd`, `elapsed_secs`, `cancel` once asked; `stale` when a run.json was left `running` by a process that died |
| `run_events` | `run_id`, `since?` (rows already read, 0), `max_chars?` (default 40000) | raw `events.jsonl` rows, then `MORE: ... since=N`, `END of events.` or, while running, `END of events so far` |
| `run_room` | `run_id`, `since?` (room seq already read, 0), `max_chars?` (default 40000) | `room.jsonl` rows with a seq after `since`, the run's secrets redacted, then `MORE: ... since=N`, `END of room.` or, while running, `END of room so far` |
| `run_result` | `run_id`, `max_chars?` (default 60000) | `report` `{file, chars, truncated, text}`, `ledger` `{file, entries}`, the whole `run.json`, with the run's secrets redacted |
| `run_resume` | `run_id`, `vars?` | `{run_id, run_dir}`: the stopped run continues under its id (see Resume and replay); refused while it is live, past `--max-concurrent`, for a playbook no longer under the roots, a workspace that no longer passes the workspace checks, or vars that do not match |
| `run_replay` | `run_id`, `from`, `playbook`, `vars?` | `{run_id, run_dir}` of a new run that reuses the run's work before phase `from` and plays the rest with `playbook`; the same guards as `run_start` |
| `run_cancel` | `run_id` | first call `requested` (seats close cleanly, run ends `interrupted`); second call `forced` (seats still closing are killed) |

Playbooks are only run from under `--playbooks` roots, and files or directories
that resolve outside them through a symlink are ignored; a name is the playbook's
`name` (ambiguous names must be given as paths). A workspace must be an existing
directory; with `--workspace-root` relative paths resolve under it and anything
that resolves outside it (symlinks included) is refused, without one it must be
absolute. A workspace may not equal, contain or sit inside a playbook root or
`--out`. Any path with `..` is refused. Run files (report, ledger, events, run.json)
are never read through a symlink.

A client's `vars` may not set a var the playbook defines in `[vars]`, uses in any
seat's `mcp`/`env`, reads as a `when` flag or expands a seat template from, unless
the playbook allows it:

    [serve]
    client_vars = ["desk_key", "skeptic", "units"]
    max_items = 16

A client list for a seat template may have at most `max_items` rows (default 32).

The local `--var` and `--var-file` of `hive run` are not restricted.
`--max-concurrent` (default 1) bounds live runs. The run list lives in memory, but
on startup every directory under `--out` with a `run.json` is indexed as a finished
run, so status, events and results survive a restart (run id = directory name). The first SIGINT/SIGTERM/SIGHUP/SIGQUIT
cancels every live run and waits for its seats to close; a second kills them.

### Server vars

`serve-mcp --var-file <file>` (repeatable; later files win) binds operator vars into
every run the server starts: credentials a seat needs that no client should hold or
choose, such as a bridge URL and bearer. Same loader and permission check as
`hive run --var-file` (TOML or JSON; on unix owned by you and refused if group or
others can read it). Files are read once at startup; a missing, unreadable or shared
file stops the server from starting, and edits take effect only after a restart.

- Precedence: playbook `[vars]` < server var files < the client's allowed `vars`.
- A client `vars` key that names a server var is refused, by `run_start` and
  `playbook_validate`, whatever `[serve] client_vars` says.
- Every value written as a string in the files (inside tables too, numeric-looking
  or not; empty strings excepted) is a run secret from the first event, together
  with its base64 (standard and URL-safe, padded or not), lowercase hex,
  percent-encoded and JSON-escaped forms. TOML/JSON flags and numbers are not
  secrets. A string shorter than 8 characters stops the server from starting:
  it would redact ordinary words, so plain settings belong in the playbook's
  `[vars]`.
- Secrets are redacted before they reach disk in `acp-*.jsonl`, `events.jsonl`,
  `run.json`, `room.jsonl`, the report and the ledger, and in the run's error and
  the `run_status`, `run_result` and `playbook_validate` output, also for runs
  indexed after a restart (when the server starts with the same files).
- Redaction is literal: it replaces the value and the encodings above, nothing
  else. A seat that can read a secret (through its env, a file or a prompt) can
  still leak it in another form, for example split, reversed or re-encoded at
  a client's request in the brief. A secret embedded in a larger encoded value
  (a base64 `user:password` Basic auth header, say) is not caught either. Pass
  secrets as MCP headers (which the agent process hands to its MCP client)
  rather than in `env`, where the agent's own shell tools can read them.
- `playbook_list` and `playbook_validate` treat server vars as defined.

A desk bridge whose address and token stay on the server:

    # /etc/hive/desk.toml, chmod 600
    bridge_url = "http://127.0.0.1:8787/mcp"
    bridge_bearer = "<bridge token>"

    # playbook
    [defaults]
    mcp = [{ type = "http", name = "bridge", url = "{bridge_url}",
             headers = [{ name = "Authorization", value = "Bearer {bridge_bearer}" }] }]

    HIVE_SERVE_TOKEN=... hive serve-mcp --playbooks packs/ --var-file /etc/hive/desk.toml

`cargo test --workspace` runs everything with no agent CLI, login or network.
Live checks: `cargo test -p hive-fake-agent --test live -- --ignored` (two Claude
seats, and one Codex seat on the user's own `~/.codex` login with model hint `6-astra`).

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
  here it uses the seat's `fallback_model`.
- **serve-mcp reads whole files per call.** `run_events` and `run_result` re-read
  `events.jsonl` each call; fine for runs of thousands of rows, not for millions.

## Next

1. resume / replay a run from `events.jsonl` and `room.jsonl`
2. Codex live check of a whole playbook seat (`agent = "codex"`); the seat-level check passes
3. bench pack (`hive/bench.py`) as an external playbook plus cards
