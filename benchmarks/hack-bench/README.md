# hack-bench — blind, graded benchmark of the audit desk on real hacks

Goal: measure whether the desk finds the **exact** vector of a real historical hack
(DeFiHackLabs incidents), proves it, and keeps its severity — without being handed
the answer. Nothing is tuned until it can be measured here.

```
incidents/<id>.toml   ground truth (vectors), blind settings, task scope   — never shown to the desk
task-template.md      the one generic task every incident is dispatched with
run.py                reset | export | preflight | dispatch | nudge | collect
grade.py              report -> per-vector HIT / BELOW_SEVERITY / MISS + proofs + leak scan
runs/<id>/<stamp>/    one directory per run: task, run.json (nudges, timing), report, proofs,
                      forge-rerun.txt, events.jsonl, usage.jsonl, SCORE.md, score.json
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
Role cards live in `hive_pack/cards/` (copied from `hive/cards/`; `cards/seats/<facet>.md`
is `reviewer.md` + the slice card, as `bench.py --cards` joins them). Attribution
comments stay in the files and are stripped before a seat sees a card.

```bash
cargo build -p hive-cli --manifest-path ~/Work/hive-harness/Cargo.toml
python3 hive_rs.py incidents/<id>.toml --dry-run       # render + hive validate/dry-run, no agents
set -a; source ~/Work/.codeguard-desk.env; set +a
HIVE_REV=<harness commit> python3 hive_rs.py incidents/<id>.toml [--skeptic] [--coverage] [--no-cards]
```

`hive_rs.py` exports the incident, starts a blind bridge, runs `run.py` preflight plus
its own checks (playbook, brief and cards repeat no held-out grader phrase and name no
graded code; the binary exists; the harness pin holds), renders the playbook with the
bridge URL/bearer, facet briefs (`facet_text`) and refuter rules (`refute_text`) into
`runs/<id>/<stamp>-hivers/playbook.rendered.toml` (0600, deleted when the run ends; a
copy with the bearer redacted is kept), runs `hive run ... --run-dir <run>/hive`, then
maps the Rust run (ACP logs -> `transcript-<seat>.jsonl`, reviewer posts -> `hive.md`,
lead report -> `final-message.md`, costs/turns/tool calls -> `run.json`, mode `hive-rs`)
and calls `run.py collect`.

The card scan allows standard ERC-20/ERC-4626 function names (`STANDARD_FUNCTIONS`:
deposit, withdraw, transfer, ...); the playbook and brief do not, and held-out grader
phrases are never allowed anywhere. `reviewer-math.md` differs from `hive/cards` only
where held-out hints were removed. `--no-cards` matches the Python bench default.

Workarounds that go away as the harness gains each feature:

| Harness feature | Replaces here |
|---|---|
| `"@null"` -> JSON null in `meta`/`mcp` | nothing to remove; the preflight check "harness turns "@null" into JSON null" starts passing |
| `--var-file` | the rendered 0600 `playbook.rendered.toml` as the carrier for run-time values |
| `{var}` templating in `mcp`/`env` | `fill()` substituting `{bridge_url}`/`{bridge_bearer}` into the TOML text |
| object vars (`{facet.$seat}`) | per-seat `vars = { facet = "{facet_<id>}" }` filled by `fill()` |
| `card_files = [...]` | the pre-joined `cards/seats/<facet>.md` and `inline_cards()` |
| `enabled`/`when` flags on seats and phases | the `#+skeptic`/`# -skeptic` and coverage line tags and `toggle()` |
| `hive --version` with the build rev | reading `built_rev` back from the Rust run.json after the run (`rev_mismatch`) |

Harness pin: `run.json.harness` records the checkout (`HIVE_HARNESS`, default
`~/Work/hive-harness`), its `rev` and `dirty` state, the binary (`HIVE_BIN`), and the
`built_rev` the binary stamps into its own run.json (`rev_mismatch` when the binary was
built from another commit). With `HIVE_REV=<sha>` preflight refuses unless the checkout
is clean and at that commit. `run.json.playbook` holds the sha256 of `audit.toml`, of the
whole pack (playbook + cards), of the redacted rendered playbook, and the harness's own
`run_sha256` of the file it ran.
