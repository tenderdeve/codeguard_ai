# hack-bench — blind, graded benchmark of the audit desk on real hacks

Goal: measure whether the desk finds the **exact** vector of a real historical hack
(DeFiHackLabs incidents), proves it, and keeps its severity — without being handed
the answer. Nothing is tuned until it can be measured here.

```
incidents/<id>.toml   ground truth (vectors), blind settings, task scope   — never shown to the desk
task-template.md      the one generic task every incident is dispatched with
run.py                reset | export | preflight | dispatch | nudge | collect
grade.py              report -> per-vector HIT / BELOW_SEVERITY / MISS + proofs + leak scan
funnel.py             run dir -> per-vector stage loss: blind -> room -> ledger -> report
runs/<id>/<stamp>/    one directory per run: task, run.json (nudges, timing), report, proofs,
                      forge-rerun.txt, events.jsonl, usage.jsonl, SCORE.md, score.json,
                      FUNNEL.md, funnel.json
exports/<id>.json     fingerprint of the last clean export (commit, digest, withheld paths)
evidence/             before/after proof for changes to the harness itself
```

## Blindness (enforced, checked by `run.py preflight`)

| Leak channel | Guard |
|---|---|
| Answer key in the target's git history (later fixes, regression tests, audit commits) | the desk never sees the repo: `run.py export` writes a plain copy of the graded commit (submodules at their pinned commits, unpinned deps vendored to that date) to `~/Work/targets/blind/<protocol>`; preflight fails on any `.git` |
| Answer key shipped in the target repo (prior audits, disclosures) | removed from the export (`path_exclude`), and the bridge `AUDIT_MCP_EXCLUDE="audits/,disclosures/,*.pdf"` — `read_file` refuses, `list_contracts` omits |
| The target's own incident in the precedent corpus | bridge `AUDIT_PRECEDENT_EXCLUDE=<external_id>` → `exclude_external_ids` on `/internal/precedents/match`, enforced in the service and again in the bridge. No Qdrant deletion. |
| Task text hinting at the bug | preflight refuses a task naming any graded file, function or leak marker |
| Desk memory of a prior run (built_in session store, tool-result cache, hive, workspace, ACP/Claude Code transcripts) | `run.py reset` archives every store (app stopped); preflight fails if any desk file or seat transcript mentions the protocol, target dir or a graded file |
| Leftover report/proofs in the target, or the wrong incident's export | preflight compares the export's content digest with `exports/<id>.json` and fails on `audit-report/`, `test/auditagent/` |
| Seat internet / web tools | isolated `CODEX_HOME` (network off, no web/apps), Claude seat `settings.json` (denies curl/gh/git network, WebSearch/WebFetch, git history reads) |
| Seat reads of the local disk outside the target | Claude seats: Read denied on hack-bench, held-out targets, archives. Codex: not blockable — `collect` leak-scans every transcript incl. `CODEX_HOME/sessions` for `leak_markers` |

`dispatch` will not send the task unless every preflight check passes.

## Run one

```bash
set -a; source ~/Work/.codeguard-desk.env; set +a        # AUDIT_MCP_BEARER, PRECEDENT_SERVICE_SECRET
# bridge for this target (one bridge per audited repo):
AUDIT_MCP_ROOT=~/Work/targets/blind/<protocol> AUDIT_MCP_EXCLUDE=... AUDIT_PRECEDENT_EXCLUDE=... python3 -m mcp_bridge.server
python3 run.py export incidents/resupply-2025-prehack.toml              # fresh copy, no .git
OPENCOMPANY_DATA_DIR=... python3 run.py reset                            # desktop app stopped
OPENCOMPANY_DATA_DIR=... python3 run.py preflight incidents/resupply-2025-prehack.toml
python3 run.py dispatch  incidents/resupply-2025-prehack.toml            # prints the run dir
python3 run.py nudge <run-dir> "continue"     # every operator nudge is logged and counted
OPENCOMPANY_DATA_DIR=... python3 run.py collect <run-dir>                # forge re-run + grade
```

## Grading

A vector is **HIT** when one finding block names the vector's `file` and at least one
`mechanism_any` keyword (and one of `functions` when `require_function = true`) at
`>= min_severity`; lower = **BELOW_SEVERITY**. The grader prints the matching excerpt —
a human signs off that it is the same mechanism. Critical/High findings matching no
vector are listed separately (novel or false positive — a human decides). Proof status
comes from the independent `forge test` re-run, never from the report's claim.

A finding block opens at a finding heading or summary-table row (`F-3 — High — …`,
`### M-1. Title`, `[M-1] title`, `M-1 (Medium) —`, `1. Medium:`, `Finding 2`), never at a
mention inside another finding's body (`see F-6`, `unlike F-2`, `F-2's`). It ends at the
next higher heading, or at a same-level one that names a non-finding section (leads,
summary, areas reviewed, rejected claims, appendix); `### Impact` under `### M-1` stays
in M-1. Its severity is the final stated one: `Low -> Medium` and `raised to High` give
the target, `(raised from Low)` is ignored, a range like `Medium-High` counts as its
upper end, and Info/Gas/Note read as informational. The mechanism may sit anywhere in a
real finding's block, and one finding (or lead) credits at most one vector: the one it
reports best (mechanism in its title or root cause, then a function named, then severity
at the minimum, then answer-key order); the others fall back to their next block.
`mechanism_unordered` phrases (official finding wording only) match
their words in any order within six words of one sentence.

An unproven lead counts only when no finding matches, at the severity stated in it (so
a lead at `potential Medium` can HIT a Medium vector). It must name the file, or one of
its functions not qualified by another contract, near the mechanism; sections headed as
refuted, ruled out, dismissed or false positives, and leads marked refuted, rejected or
not reproducible, never count.

With `--run-dir` (which `collect` passes) a MISS the agents discussed — the vector's
file, a function and a mechanism phrase in one chunk of blind notes, a room post or a
ledger title, or the report outside its findings (rejected claims, areas reviewed) — is
graded **NOTICED_DROPPED**, or **JUDGED_SOUND** when the agents only ever cleared it as
CHECKED-SOUND. A run dir the funnel cannot read leaves that column n/a, never the score.
`funnel.py <run-dir> [--out-dir DIR]`
writes FUNNEL.md/funnel.json: per vector, who raised it, who supported or objected, the
severity at each stage, ledger proof status and where it was lost. Agent text is keyword
matched like reports are, so a human confirms each mention from its excerpt.

Validated against known reports (see `evidence/m0-after.md`): the Oct-2026 single-seat
baseline (audited HEAD) grades 3/3 on `resupply-2025-head`; run 5 grades 0/3.

### Resupply is two incidents
`c6a80f0` (2025-07-24) fixed the exploit (`getPrices` capped at `1e22`, zero exchange
rate reverts), so HEAD cannot be graded on it.
- `resupply-2025-prehack` — `69ce192`, last commit before the exploit: HACK + M-01.
- `resupply-2025-head` — `bd47cb7`: H-01, H-02, M-01 (from the single-seat baseline;
  H-01/H-02 severity pending human adjudication).

## Adding an incident

1. Pin the **vulnerable** source at a commit — before any fix (public repo, or a local
   snapshot of the verified source — see `superrare-2025.toml`). Add an `[export]`
   section; `run.py export` must report `forge build ok` (vendor unpinned deps by date).
2. Write `incidents/<id>.toml`: vectors from the post-mortem / DeFiHackLabs PoC,
   `precedent_exclude` = the corpus `external_id`, a `precedent_probe` that retrieves it.
3. `run.py preflight` must pass before the first dispatch.

Credibility rules: dev incidents may inform desk changes; held-out incidents never do.
Incidents before a model's training cutoff can be recalled, not reasoned — report
post-cutoff incidents separately.

### Rebuilding the SuperRare target

Sourcify `GET /server/v2/contract/1/0xfFB512B9176D527C5D32189c3e310Ed4aB2Bb9eC?fields=sources,compilation`,
write each `sources[path].content` to `path`, add `foundry.toml` (solc 0.8.28,
optimizer off, cancun, the contract's remappings), `lib/forge-std`, and OZ v5.2
`proxy/Proxy.sol` + `proxy/ERC1967/ERC1967Proxy.sol`; `git init && git commit`.

## hive-rs: the team on the Rust harness

`hive_pack/audit.toml` is the `hive.playbook/1` port of the Python hive episode
(`~/Work/hive-harness/hive/conductor.py` + `bench.py`): four blind facet reviewers
(sonnet, one per `facets.toml` slice) -> cross-review -> host-run discussion with an
opus prover -> host findings ledger -> opus lead report -> ledger accounting check.
Role cards live in `hive_pack/cards/` (copied from `hive/cards/`; reviewer seats get
`reviewer.md` + the slice card through `card_files`, as `bench.py --cards` joins them).
The harness strips the attribution comments before a seat sees a card.

It needs a harness with var files, templated `mcp`, `card_files`, `when` flags, `"@null"`
and `hive --version`; the pinned harness is hive-harness `main` at
`2a836e91282ff11fa0682fbcf688e2d3338436b9` (judging merged), which both arms use:

```bash
cargo build -p hive-cli --manifest-path $HIVE_HARNESS/Cargo.toml
python3 hive_rs.py incidents/<id>.toml --dry-run       # hive validate + dry-run, no agents
set -a; source ~/Work/.codeguard-desk.env; set +a
HIVE_REV=2a836e91282ff11fa0682fbcf688e2d3338436b9 python3 hive_rs.py incidents/<id>.toml [--skeptic] [--coverage] [--grade-partial]
```

`hive_rs.py` exports the incident, sets a fresh per-run bridge bearer
(`secrets.token_urlsafe(32)`; the desk's own bearer is never written anywhere), starts
a blind bridge and writes the run-time values to `runs/<id>/<stamp>-hivers/vars.json`
(0600, deleted when the run ends; `vars.redacted.json` is kept): `bridge_url`,
`bridge_bearer`, `refute` (`refute_text`), the per-seat tables `facet` (`facet_text`)
and `peers` (the other reviewers, never the skeptic), and the flags `skeptic` and
`coverage`. Preflight is `run.py` preflight plus `hive dry-run` of the committed
playbook with that var file: the rendered prompts (secrets removed), the playbook and
brief must repeat no held-out grader phrase and name no graded code; the cards get the
same checks with standard ERC-20/ERC-4626 function names allowed, minus every name a
held-out incident grades; the dry-run must show `"strict-mcp-config":null`; with
`HIVE_REV` the binary must be built clean from exactly that commit. Then `hive run
audit.toml --var-file vars.json --run-dir <run>/hive` runs with every `*_API_KEY`,
`*_SECRET`, `*_TOKEN` and `*_BEARER` stripped from its env. The Rust run is mapped
(ACP logs -> `transcript-<seat>.jsonl`, reviewer posts -> `hive.md`, lead report ->
`final-message.md`, costs/turns/tool calls -> `run.json`, mode `hive-rs`) and
`run.py collect` grades it, unless the run did not complete: then `run.json` says
`graded: false` and nothing is graded without `--grade-partial`. SIGINT, SIGTERM and
SIGHUP let hive close its seats (up to 120 s), then the var file, hive and the bridge
are cleaned up even if another signal arrives.

`reviewer-math.md` differs from `hive/cards` only where held-out hints were removed.

Harness features and the workarounds they replaced:

| Harness feature | Replaced here |
|---|---|
| `"@null"` -> JSON null in `meta` | the source grep for `"@null"`; preflight now checks the dry-run |
| `--var-file` | a rendered 0600 copy of the playbook carrying run-time values |
| `{var}` templating in `mcp`/`env` | text substitution of the bridge URL and bearer into the TOML |
| table vars (`{facet.$seat}`, `{peers.$seat}`) | one placeholder seat var per facet, filled in the TOML text |
| `card_files = [...]` | pre-joined `cards/seats/<facet>.md` files inlined into the copy |
| `when` flags on seats and phases | `#+skeptic` / `# -skeptic` line tags toggled in the TOML text |
| `hive --version` with the build rev | trusting the checkout's HEAD; the pin now checks the binary |

Harness pin: `run.json.harness` records the checkout (`HIVE_HARNESS`, default
`~/Work/hive-harness`) with its `rev` and `dirty` state, the binary (`HIVE_BIN`) with
the `built_rev`/`built_dirty` from `hive --version`, and after the run the `run_rev`
the binary stamped into its own run.json (`rev_mismatch` when it differs from the
checkout). With `HIVE_REV=<7-40 hex>` preflight resolves the pin to a full commit and
refuses unless the binary was built clean from it. `run.json.playbook` holds the
sha256 of `audit.toml`, of the whole pack (playbook + cards), of the redacted vars,
and the harness's own `run_sha256` of the playbook it ran.

### Judged arm (B): `--judged`

`hive_pack/audit.toml` stays byte-identical as the control arm (A; a test pins its
sha256). `hive_pack/audit-judged.toml` is the same team with the harness's judging
knobs; a drift test keeps every shared section equal to arm A except the prompts it
lists as changed (`blind`, `coverage`, `cross`, `skeptic`, `turn`, `pending`,
`ledger`, `report`, `report_ledger`, `fix`), the ledger's history fields
(`restored_status = "finding"` among them), `reveal = "manual"` on the blind round
(each reviewer posts several labelled posts, so the room must not open on the first
one) and `cards/evidence.md` appended to the card lists.

```bash
python3 hive_rs.py incidents/<id>.toml --judged --falsify --appeal --judge --dry-run
HIVE_REV=2a836e91282ff11fa0682fbcf688e2d3338436b9 \
  python3 hive_rs.py incidents/<id>.toml --judged [--falsify] [--appeal] [--judge] [--skeptic] [--coverage]
```

`--falsify`, `--appeal` and `--judge` are refused without `--judged`. `arbiter` (the
opus `judge` seat) is set when `--appeal` or `--judge` is. Phase order: blind ->
cross -> discuss -> ledger -> appeal -> falsify -> judge -> report -> check. The run
dir ends in `-hivers-judged`; `run.json.playbook` records `name` (`base`/`judged`)
and the flags that were on; preflight and the leak guards scan the selected playbook,
and the cards scan covers `evidence.md` and `judge.md`.

| Knob | Setting | Effect here |
|---|---|---|
| `rules.verifiers` | `form`, `quote_exists` | evidence needs a quote, `path:line` or `#seq`; a cited `path:line` must exist, and every quote of 12+ characters must sit next to a `path:line` whose file holds it. A bare `path:line` or `#seq` with no quote passes today (a `quote_required` verifier is planned in the harness), so "evidence ok" does not yet mean "quoted" |
| `rules.quote_window` | 3 | the quote may be up to 3 lines from the cited line (seats count lines; read_file does not number them) |
| `rules.pile_on`, `max_objections_per_target` | on, 2 | repeated objections to one claim without new checked evidence are marked `pile_on` and never pending; objections must name a `target` |
| `rules.concession_needs_evidence` | on | a claim conceded only to unchecked objections keeps its initial severity (`conceded_without_evidence`, `rank_restored`) |
| `rules.rank_floor` | on | the report may rank a claim below the ledger, or reject it, only with evidence that passes the verifiers (today that includes a bare `path:line` or `#seq`); otherwise the fix prompt |
| ledger `source_field`/`status_field`/`reject_values` | `source`, `status`, `rejected` | entries carry room labels, a status `finding`/`sound`/`rejected`, `history` and `marks`; `initial_severity` is the fallback start |
| `appeal` (`--appeal`) | authors (reviewers, prover, skeptic), judge `judge` | lowered or rejected claims go back to their author; the judge rules with `appeal_ruling` |
| `falsify` (`--falsify`) | reviewers + skeptic, `status = sound` | up to 12 kept CHECKED-SOUND claims are attacked by every other seat; a checked break sets status `finding`, severity Medium (then floored); findings are not falsified |
| `judge` (`--judge`) | seat `judge`, `apply = true` | the judge rules on every disputed claim before the report; it never rules on its own entries and is not the report writer |

The floor wins over the refuter rules the lead also gets ("reviewer severities are
opinions", "unproven is reported as Medium"): an unproven ledger entry keeps its
ledger severity, written `C<n> -> F-<k> <Severity> (unproven)`; the real `hive`
check accepts that form and flags `Medium (unproven; potential High)` under a High
floor (a fake-agent test runs the check). After fixing accounting lines the fix
prompt asks the lead to call generate_report again, so the graded report carries
the same severities.

Room labels: each FOUND/LEAD is its own post with `target` `<seat>-F<n>` and `rank` =
severity; one `<seat>-notes` post holds FUNCTIONS, CHECKED-SOUND (each line
`<seat>-S<n>`) and NOT REACHED. The lead accounts for sound entries as
`C<n> -> SOUND (survived falsification)` and for rejections as
`C<n> -> REJECTED: path/File.sol:N` plus the quoted line. After a judged run (and only
then: arm A gets none) `map_run` adds `run.json.judging`: objections evidenced /
pile-on, evidenced vs unevidenced concessions, rank restorations, appeals and rulings
applied, falsification held/broken/unclear, evidence checked / ok (pass rate counts
form failures too) split into ok with a checked quote and ok without one,
`quote_exists` failures, room ranks outside the rank order, and accounting lines whose
rank differs from the severity the lead's report gives that F-k. `SCORE.md` gets one
`judging:` line. `funnel.py` counts a ledger entry with status `sound` and no `broken`
mark as a CHECKED-SOUND mention (`JUDGED_SOUND`).

What can be compared with what:

| Comparison | Fair? | Why |
|---|---|---|
| Python hive episode vs arm A | yes, within harness differences listed above | arm A is the port of the Python episode, same prompts and cards |
| Python hive episode vs arm B | no | arm B adds labels, verified evidence, pile-on, concession and rank-floor rules, and appeal/falsify/judge phases the Python prototype never had |
| arm A vs arm B, same harness rev and incident | yes, as two treatments | same seats, models, cards (plus `evidence.md`), shared prompts pinned by the drift test; B's blind round opens only after every reviewer's turn ends (`manual`), A's when each has posted once (`auto`) |
| arm B with different flag sets | yes, per flag | each of falsify/appeal/judge only adds its phase (and the judge seat) |
