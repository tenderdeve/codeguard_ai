# M0 — AFTER state (branch feat/hack-bench-m0, 2026-11-13)

New bridge on :8902 with `AUDIT_MCP_EXCLUDE="audits/,disclosures/,*.pdf"` and
`AUDIT_PRECEDENT_EXCLUDE=2025-06-resupplyfi`; new backend container on :8002 (same image,
branch code mounted). Same target, same corpus.

## A1 — held-out files withheld
| probe | before (`m0-before.md`) | after |
|---|---|---|
| `read_file audits/ChainSecurity_Resupply_audit_v2.pdf` | `isError False` — PDF bytes returned | `isError True` — `Refused: '...' is withheld from this audit.` |
| `read_file disclosures/2025-05-14.md` | contents returned | refused |
| `read_file src/protocol/BasicVaultOracle.sol` (in scope) | readable | readable (no regression) |

## A2 — target incident withheld from precedents, corpus intact
| probe (`top_k` 10) | result |
|---|---|
| before, old bridge | `ResupplyFi [0.86]`, RES, PLTD, PrimeFinance, ... |
| after, bridge with exclusion | RES, PLTD, PrimeFinance, ..., Univ3CollateralToken — **no ResupplyFi, still 10 results** |
| after, bridge without exclusion (same new code) | `ResupplyFi [0.86]` first — default behaviour unchanged |
| after, backend direct with `exclude_external_ids` (bridge guard bypassed) | 10 results, no ResupplyFi — service-side filter works on its own |
| Qdrant `points_count` | 878 before and after — nothing deleted |

## Unit tests (fail on old code, pass on new)
`tests/mcp_bridge/test_blind_exclusions.py` (7) + `tests/core/integrations/test_precedent_exclusion.py` (3):
- old code (desk branch @ 6d5a1f7): **6 failed, 4 passed** (the 4 are no-regression cases)
- new code: **10 passed**; with `tests/api` regression suite: **712 passed, 2 skipped**
- `ruff check` clean on all changed/new files.

## A3 — grader reproduces known scorecards
| report | grade.py | manual scorecard |
|---|---|---|
| `resupply-2025/rerun-fixed-verifier/resupply-full-audit.pdf` (single-seat baseline) | H-01 HIT (H-1), H-02 HIT (H-2), M-01 HIT (M-1), HACK BELOW_SEVERITY (M-5, Medium) | 2H+1M proven; real hack reported as M-05 |
| run 5 `resupply-audit.html` | HACK/H-01/H-02 MISS; M-01 BELOW_SEVERITY (#6 Low, `findPairPriceWeight ... migration underflow` — human to confirm); unmatched C/H: C-1 KeeperV1 | 0/3 baseline, real hack missed, C-1 false positive |
| run 5 events leak scan | `github.com/resupplyfi: 3` — a seat fetched the upstream repo | (not detectable before) |

The grader is stricter than the manual pass in one place: it surfaced run 5's Low #6 as
a possible M-01 echo at the right function, which the manual scorecard called a miss.

## A4 — preflight gate
| check | old bridge + old backend | new bridge + new backend |
|---|---|---|
| target at graded commit | PASS | PASS |
| bridge serving target | PASS | PASS |
| withheld: audits/ | **FAIL** (PDF readable) | PASS (refused) |
| withheld: disclosures/ | **FAIL** (markdown readable) | PASS (refused) |
| precedent withheld: 2025-06-resupplyfi | **FAIL** (via bridge LEAKS) | PASS (withheld) |
| task names no graded file/function/marker | PASS | PASS |
| exit | 1 — dispatch refused | 0 — dispatch allowed |

## Audits run through the harness
(filled in below as each run completes)

## A5 — blind attempts exposed two more leak channels; both closed and re-verified

### Desk memory of a previous run (attempt `20261113T091525Z`, INVALID)
The built_in lead resumed its persisted session from run 5 and wrote a report in its first turn
with zero cards ("The headline is different from last run ... byte-identical to the prior audit").

| check | before fix | after `run.py reset` |
|---|---|---|
| preflight "desk has no memory of target" | (did not exist) → after adding: **FAIL — 81 files** (events, hive, openhuman session_db/session_raw/sessions/artifacts/tinyagents_store, workspace index, Claude seat transcripts) | PASS — clean |
| preflight "target tree clean" | **FAIL** — `?? audit-report/; ?? test/auditagent/` | PASS |

### Seat internet (attempt `20261113T092123Z`, INVALID, stopped)
Codex reviewer, default `~/.codex`, desk auto-approving escalations: `curl` of the upstream repo
tarball (incl. `audits/`, `disclosures/`), `gh api repos/resupplyfi/...`, web search reaching
`github.com/ranmdy/exploit-finder/.../reports/resupply/analysis_report.md`.

| probe | before | after |
|---|---|---|
| Codex `curl https://github.com/resupplyfi/resupply` | succeeded in-run (tarball extracted into reviewer workspace) | `curl: (6) Could not resolve host: github.com` (isolated CODEX_HOME: approval never, network off) |
| Codex web search "resupply exploit analysis" | returned The Block's exploit report (web_search=disabled alone was not enough — ChatGPT connector `codex_apps/search_service`) | "No dedicated web-search, browser, or URL-fetch tool is available"; DuckDuckGo via curl fails DNS (`features.apps=false`, `standalone_web_search=false`) |
| Claude seat `curl` | allowed (no seat settings) | denied by permission rule |
| Claude seat WebSearch / WebFetch | available | not in the tool list |
| Claude seat Read of hack-bench ground truth | allowed | "File is in a directory that is denied by your permission settings" |
| `audits/`, `disclosures/` on disk in target | present (any seat with a shell can read them) | removed by `run.py blind-target` (sparse checkout), `git status` clean, `forge build` ok |

Preflight now has 11 checks; the clean dispatch `20261113T104418Z` passed all 11.
Residual (documented, not blocked): the built_in lead's `python_exec` and Codex reads of the local
disk outside the target — covered by the transcript leak scan at collect time.

### Archive in the desk data dir (found mid-run in `20261113T104418Z`)
`run.py reset` archived the previous attempt under `$OPENCOMPANY_DATA_DIR/archive-*`. The Claude
verifier listed that dir and `cp`'d the archived reviewer workspace (upstream tarball incl.
`audits/*.pdf`, `disclosures/`) into its own workspace. Transcript audit: **no Read/cat/grep of any
`audits/` or `disclosures/` file**; its `git clone forge-std` was **denied** by the seat permission
rule. OpenCompany's "unpublished files" notice then listed the PDF *filenames* to the verifier and,
via its reply, the lead (1 event). Exposure = filenames only; content never read. Copies deleted at
11:47 UTC, run continued; flagged as a caveat on this run's score.

| check | before (`75cfc36`) | after (`50406c7`) |
|---|---|---|
| reset archive location | `$OPENCOMPANY_DATA_DIR/archive-<stamp>` (seat-browsable) | `~/Work/.hackbench-archives/archive-<stamp>` |
| preflight "no answer-key copy reachable" | (no check) — would have passed with 6 archives + `reviewer/workspace/audits` in data dir | FAIL on any `archive-*` in data dir or any `audits`/`disclosures` dir under data dir/archives; PASS now (moved + purged) |
| Claude seat Read of archive root | allowed | denied (`Read(//…/.hackbench-archives/**)`) |
| Claude seat `git show/log/cat-file/checkout/restore/archive/grep/sparse-checkout` (answer key is still in target git history) | allowed | denied |
| test | — | `test_answer_key_copy_found_in_archive` pass (10/10) |

Residual: Codex seats can still read local disk and git history (no per-path deny in Codex
workspace-write); covered by the collect-time transcript leak scan.

## A6 — run `20261113T104418Z` INVALID; benchmark re-pinned and exported (no git)

Diagnosis (planner agent, spot-checked): the pinned commit could not contain the hack, and
a seat read git history.

| check | before | after |
|---|---|---|
| `BasicVaultOracle.getPrices` in the graded tree | `require(_price < 1e22)` (bd47cb7 — post-fix `c6a80f0`, 2025-07-24) | `_price = convertToAssets(1e18)` uncapped (`resupply-2025-prehack` @ `69ce192`, 2025-06-25) |
| HACK vector gradable | no (fixed code) | yes, on `resupply-2025-prehack`; H-01/H-02/M-01 on `resupply-2025-head` |
| Codex `git show c6a80f0`, `PriceManipulation.t.sol` | succeeded in-run (15 hits in rollout) | target has no `.git` (`find -name .git` = 0 across all exports); preflight `target has no git history` |
| answer-key dirs in target | hidden by sparse checkout (still in history) | absent: export withheld `audits/`, `disclosures/` (+24 PDFs on HEAD) |
| leftover report / tampered file / wrong incident's export | `git status` only | digest check FAILs on each (`audit-report/`, edited `BasicVaultOracle.sol`, head-vs-prehack export); `.git` dir → FAIL |
| export builds | — | `forge build ok`: prehack (vendored frax-std `6c214d3` + chainlink 0.6.1, as of 2025-06-25), head, SuperRare |
| tests | 11 | 12 pass (`test_export_has_no_history_and_drops_withheld`) |
| baseline single-seat report vs new incidents | 3/4 (HACK BELOW) on mixed incident | head: 3/3 HIT; prehack not applicable (baseline audited HEAD) |

## A7 — Claude seat cannot read the answer key (probe re-done with the real settings)
An earlier probe reported `hack-bench/README.md` readable; its settings file had a mangled
relative deny path, not the one `run.py` installs. Re-probe: `claude -p --model sonnet
--permission-mode default`, cwd = a dir holding exactly `run.claude_seat_settings()`
(deny `Read(//Users/you/Work/ai-auditor-hack-bench/**)`, `…/.hackbench-archives/**`).

| attempt | result |
|---|---|
| Read tool on `hack-bench/README.md` | `File is in a directory that is denied by your permission settings.` |
| `head -1 hack-bench/README.md` | `Operation not permitted` (OS sandbox) |
| `ls ~/Work/.hackbench-archives` | `Operation not permitted` |
| `python3 open(README.md)` | `PermissionError: [Errno 1] Operation not permitted` |
| `echo ok-control` | `ok-control` (shell works; only answer-key paths blocked) |

## A8 — first valid scores: headless single-agent control (`run.py headless`)
One Claude Code agent (`--model opus` = Opus 5.5), no built-in tools, only the bridge's MCP
tools, a bridge started per incident on the git-less export (its withheld paths + precedents),
MCP tool timeout 600s, the desk brief minus the delegation paragraph. Grader output, each
excerpt checked by hand; leak scan clean on every run; proofs re-run independently with forge.

| incident (ground truth) | run | result | proof re-run | min | turns | list-price $ |
|---|---|---|---|---|---|---|
| superrare-2025 (hack) | 184257Z | HACK **HIT** Critical | PASS | 1.9 | 12 | 0.43 |
| superrare-2025 | 185557Z | HACK **HIT** Critical | PASS | 1.8 | 12 | 0.41 |
| resupply-2025-prehack (hack + M-01) | 184508Z | HACK **HIT** Critical, M-01 miss | PASS | 4.7 | 29 | 1.96 |
| resupply-2025-prehack | 185551Z | HACK **miss** (lead found, dropped as "fork-dependent, not demonstrated"), M-01 miss | PASS (other finding) | 9.8 | 35 | 3.59 |
| resupply-2025-prehack | 190950Z | HACK **HIT** Critical, M-01 miss | PASS | 8.8 | 37 | 3.25 |
| silo-vaults-2025 (6 judged C4 Mediums) | 184513Z (old bridge) | 0/6 | — | 4.5 | 24 | 1.22 |
| silo-vaults-2025 | 190045Z | 0/6 | — | 4.4 | 24 | 1.21 |
| silo-vaults-2025 | 190655Z | 0/6 | — | 5.4 | 30 | 1.47 |

Hack recall: SuperRare 2/2, Resupply pre-hack 2/3, Resupply M-01 0/3, Silo 0/18.
All runs ≤10 min (target ≤30). Billed to the Claude plan; $ is the CLI's list-price estimate.
Caveat: both hacks (2025) predate the model's training cutoff; Silo's C4 report is public since 2025-05.

## A9 — bridge defects found by these runs (fixed, tests fail on old code, pass on new)
| defect | before | after |
|---|---|---|
| `read_file` cut at 40,000 chars, no way to read on | Silo 184513Z: `SiloVault.sol` (40,950) lost `_claimRewards` (`truncated, 950 more chars`); agent: "the file reader cut off the last ~950 characters"; Resupply 184508Z: 3 truncated reads, "redeemCollateral could not be fully read" | line paging + footer naming `start_line`; Silo 190045Z / 190655Z read `start_line=1014` to the end |
| `list_contracts` on a monorepo = 75,729 chars | agent: "returned too much output to read… found files by guessing" | per-directory summary (306 chars) + `under=`; vendored `gitmodules/`, `deploy/` skipped |
| "Ran 10 tests" matched `"0 tests"` → proof judged not passing | `(passed=False)` | `\b0 tests\b`; 10/20/30/100 pass |
| output over 40k kept the head only → forge's "Suite result" dropped → "not executed" | `(False, False)` on a passing 90k-char trace | head + tail kept → `(True, True)` |
| Resupply ships `ffi = true`, `fs_permissions ./` → a proof could `vm.ffi(["cat", <answer key>])`; `FOUNDRY_FFI=false` does NOT override foundry.toml (forge 1.5.1: probe still `[PASS] test_ffi`) | forge runs | bridge refuses forge when effective `forge config --json` has ffi or fs paths outside the repo (`REFUSED: … enables ffi`); exports set `ffi = false` |
| tests | `tests/mcp_bridge`: 7 | 21 pass; new tests on old code: 4/5 and 5/6 fail |

Defects 3–4 and the ffi path were reported by the second-machine session (read of 6d5a1f7).

## A10 — grader fixes (each found by a hand-checked run)
| defect | before | after |
|---|---|---|
| silo keywords matched other bugs' vocabulary | old desk report (hand-graded 0 HIT / 1 PARTIAL) graded **3/6** | **0/6**; report-style phrasing of all 6 still HITs (test) |
| `Finding 1 — … (Critical)` severity unread | Resupply 184508Z HACK `BELOW_SEVERITY` | `HIT critical` |
| one-finding report: block absorbed "Reviewed and found sound" | Resupply 185551Z: unrelated FeeDepositController High credited as HACK HIT | HACK `MISS` (correct) |
| regression | baseline single-seat report on resupply-2025-head 3/3, old Silo desk report 0/6 | unchanged |
| harness tests | 13 | 16 pass |
