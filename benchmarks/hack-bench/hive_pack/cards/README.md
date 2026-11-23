# Seat cards

Role cards appended to each seat's system prompt by `hive/bench.py --cards`
(`card()`: reviewers get `reviewer.md` + `reviewer-<slice>.md`; other roles get
`<role>.md`; the Codex skeptic gets `skeptic.md` prepended to its first prompt).
Cards add identity, method and output discipline; the per-turn briefs stay as they are.

Measured failures (seat-findings.md, two hack-bench runs, hand-ruled):
F1 shallow single pass, cells marked sound without running the sub-case;
F2 nobody re-checks CHECKED-SOUND; F3 peers rubber-stamp (supports add no evidence);
F4 severity anchors low on "admin only" / "standard" / "trusted";
F5 missed bug classes never mentioned by any reviewer; F6 prover refusal under the
cyber-safety filter; F7 notes budget spent on listing instead of digging.

Source paths are relative to `scratchpad/skills-review/`. "Verbatim" means quoted
text (MIT only); "ideas" means rewritten in our own words.

| Card | Section | Targets | Source (repo / file / license / use) |
|---|---|---|---|
| reviewer.md | Method 1: coverage table contract x class x sub-case, five end states | F1, F5 | own; matches the `COVERAGE` pass prompt in bench.py |
| reviewer.md | Method 2: plain-language model of each value-moving function | F1, F5 | 0xsimao_0xsimao-ai / references/attack-lenses/shared-rules.md (`[Model]` marker) / no license / ideas only |
| reviewer.md | Method 4: forward + backward pass | F1 | pashov_skills / solidity-auditor/references/senior-auditor-sop.md (Inversion) / MIT / one line verbatim |
| reviewer.md | Method 5: `[Defeat: fn]` three failed attempts before sound | F1, F2 | 0xsimao_0xsimao-ai / attack-lenses/shared-rules.md :13-24 / no license / ideas only |
| reviewer.md | Method 7: saturate across siblings and contracts | F5 | 0xsimao_0xsimao-ai / simao-method.md Phase 5 / no license / ideas only |
| reviewer.md | Output: CHECKED-SOUND line shape, NOT REACHED allowed, silent sound banned, word budget to FOUND/LEADS/SOUND | F1, F7 | own (from the task-facet.md CHECKED-SOUND rule) |
| reviewer.md | Rate by trigger and impact; rationalizations list | F4 | own; task-refute.md wording |
| reviewer.md | Using the room: support needs new evidence, burden on disagreer | F3 | Archethect_sc-auditor / assets/prompts/judge.md ("prove it or lose it") / no license / ideas only |
| reviewer-ordering.md | Step ledger with A/R/W/C/X/K tags, value read vs value due | F5 | own; 0xsimao simao-method.md Phase 3 / no license / ideas only |
| reviewer-ordering.md | Cross-function algorithm over external calls | F5 | quillai-network_quillshield_skills / plugins/reentrancy-pattern-analysis/skills/reentrancy-pattern-analysis/SKILL.md :182-237 / MIT / verbatim |
| reviewer-ordering.md | Side-by-side entry/exit/holder/admin/permissionless table; writers table | F5 | pashov_skills / hacking-agents/asymmetry-agent.md Steps 2, 4 / MIT / ideas; 0xsimao flow-completeness.md / ideas only |
| reviewer-ordering.md | Cohort timing (join before / leave before) | F5 | 0xsimao_0xsimao-ai / simao-method.md Phase 4 / no license / ideas only |
| reviewer-ordering.md | Defeat = three call placements incl. callbacks | F1 | pashov_skills / hacking-agents/flow-gap-agent.md / MIT / ideas |
| reviewer-ordering.md | Rationalizations (nonReentrant, right-after, trusted) | F4 | quillshield reentrancy SKILL.md :321 / MIT / three lines verbatim |
| reviewer-integrations.md | Dependency matrix with target limits and "consulted at line" column | F5 | monad-developers_ultrafuzz / .ultrafuzz/prompts/strategies/external-dependency-boundaries.md :81-104 / MIT / ideas (its "unknown = non-finding" default dropped) |
| reviewer-integrations.md | Token behaviour grid, every cell a named outcome | F1 | quillshield / plugins/external-call-safety/.../references/weird-erc20.md (categories, matrix :230-240) / MIT / category names |
| reviewer-integrations.md | Inverse walk; push/pull table; requested vs actual | F5 | 0xsimao_0xsimao-ai / attack-lenses/flow-completeness.md / no license / ideas only; pashov flow-gap-agent.md / MIT / ideas |
| reviewer-integrations.md | Rationalizations ("standard tokens only", "target trusted") | F4 | own (explicitly rejects ultrafuzz/pashov "non-standard ERC20 out of scope") |
| reviewer-math.md | Money map + invariants | F5 | 0xsimao_0xsimao-ai / simao-method.md Phases 1-2 / no license / ideas only |
| reviewer-math.md | Division table and rounding rule; numbers-or-LEAD | F1 | pashov_skills / hacking-agents/math-precision-agent.md / MIT / verbatim |
| reviewer-math.md | Round trips A, B and N-cycle loop | F5 | pashov_skills / fizz/agents/invariant-discovery/roundtrip-rounding-analyst.md (A, B, C2) / MIT / verbatim formulas |
| reviewer-math.md | "do not excuse it as bounded dust" | F4, F5 | monad-developers_ultrafuzz / strategies/rounding-direction-audit.md / MIT / verbatim |
| reviewer-users.md | Guard consistency matrix | F5 | quillshield / plugins/semantic-guard-analysis/skills/semantic-guard-analysis/SKILL.md / MIT / one line verbatim, method paraphrased |
| reviewer-users.md | Submission vs execution checklist | F5 | auditmos_skills / skills/audit-slippage/checklist.md / MIT / three items verbatim |
| reviewer-users.md | Admin variants, sandwich the admin tx | F4, F5 | pashov_skills / hacking-agents/asymmetry-agent.md Step 5 / MIT / one line verbatim |
| reviewer-users.md | Setter boundaries | F5 | monad-developers_ultrafuzz / strategies/admin-config-boundaries.md / MIT / ideas |
| reviewer-users.md | Limits: what they measure, writes that lower it | F5 | own |
| reviewer-users.md | Edge/terminal states, last-out walk | F5 | 0xsimao_0xsimao-ai / attack-lenses/edge-states.md, shared-rules.md `[LastOut]` / no license / ideas only |
| reviewer-users.md | Rationalizations (trusted admin, emergency fn) | F4 | quillshield semantic-guard-analysis SKILL.md :245 / MIT / verbatim |
| skeptic.md | Collect every CHECKED-SOUND/N/A/NOT REACHED; expand to sub-cases via audit_checklist | F1, F2 | own (from the SKEPTIC prompt in conductor.py) |
| skeptic.md | Resurrect mode, burden on negation | F2 | Archethect_sc-auditor / assets/prompts/skeptic.md, da-protocol.md / no license / ideas only |
| skeptic.md | Argue both sides; tension = objection | F2 | Archethect_sc-auditor / hunt-adversarial-deep.md Phase C / no license / ideas only |
| skeptic.md | Cross-slice pairs of sound claims | F2, F5 | Archethect hunt-adversarial-deep.md Phase A / no license / ideas only |
| skeptic.md | Objection template with cheapest falsifier | F2, F3 | TarasBrilian_gebug-audit / skills/gebug-work/agents/vuln-hunter.md :22-54 / MIT / ideas |
| skeptic.md | Calibration: inadmissible phrases; anti-pile-on; anti-sycophancy | F3, F4 | gebug vuln-hunter.md (phrase list verbatim); agents/skeptical-triager.md :214, :225 / MIT / rewritten (USD/bounty economics dropped) |
| prover.md | Authorized regression-testing framing, neutral vocabulary | F6 | own (matches PROVER_BENCH) |
| prover.md | Read claim first; causal chain; "would obviously work" | F6 | cholakovvv_foundry-poc-mainnet-fork / SKILL.md (Reading Order, Rule 4) / MIT / one phrase verbatim, rest adapted (fork rules dropped) |
| prover.md | Assertion by defect type; end state not midpoint | F6 | cholakovvv SKILL.md (proof shape, assertion rules) / MIT / adapted; gebug / agents/exploit-writer.md :59-71 / MIT / did-not-revert rule |
| prover.md | Keep the pipeline real; mock only out-of-scope deps | F6 | cholakovvv SKILL.md Rule 5 / MIT / adapted ("no mocks" -> mocks only outside scope) |
| prover.md | Check the test can fail; harness failures are not results | F6 | own; monad-developers_ultrafuzz / rounding-direction-audit.md / MIT / ideas |
| lead.md | Overturned CHECKED-SOUND = claim; re-run three weakest sound lines | F2 | own (LEDGER prompt in conductor.py; old single refuter behaviour) |
| lead.md | Four gates; speculative interruption clears | F4 | pashov_skills / solidity-auditor/references/judging.md / MIT / verbatim line |
| lead.md | Admin findings need a named unprivileged amplifier | F4 | pashov judging.md Gate 3 / MIT / amplifier list verbatim (its "REJECT" rule not imported: without an amplifier the brief's trusted-role rule applies); Archethect da-protocol.md Privilege Rule / no license / ideas only |
| lead.md | Lead promotion (echo, convergence, partial path) | F5 | pashov judging.md / MIT / ideas |
| lead.md | Severity calibration: ledger floor; argue higher; admin-would-not; rounding Low only if not loopable; standard not a mitigation | F4 | 0xsimao_0xsimao-ai / references/severity-calibration.md / no license / ideas only; task-refute.md; ultrafuzz severity-classification.md / MIT / ideas (its "reckless admin Low at most" and "non-standard ERC20 out of scope" caps not imported) |
| lead.md | Report accounting, LEDGER ACCOUNTING | F2 | own (LEDGER_RULE in conductor.py) |
| host.md | Speaker choice: settle disputes, unreached cells, thin agreement | F2, F3 | Archethect_sc-auditor / hunt-adversarial-deep.md Phase A / no license / ideas only |
| host.md | Instructions ask to test, never to confirm; ledger floor | F3, F4 | own |
| evidence.md | Cite `path:line` as the bridge gives it (path from read_file's header, line number from read_file's gutter or trace_calls), quoted line in backticks next to it; citations that do not check out, or carry no quote, count for nothing | F3, F4 | own; the citation shape the harness's `quote_exists` verifier resolves (judged arm only) |
| evidence.md | Backticks/double quotes only for code within 3 lines of the cited line; identifiers named plainly; never quote the claim objected to (one bad quote fails the whole post) | F3 | own; follows how `quote_exists` fails a post on any unanchored or missing quote (judged arm only) |
| evidence.md | Numbers only alongside a cited, quoted line; overrides card wording that accepts numbers alone | F3 | own; follows the harness's `quote_required` verifier (judged arm only) |
| evidence.md | Room labels `<seat>-F<n>` / `<seat>-S<n>` as `target`; repeats without a new cited line do not count | F2, F3 | own; matches the harness's `pile_on` / `max_objections_per_target` rules (judged arm only) |
| judge.md | Rule on checked lines, never on objection count; `pile_on` and `evidence_ok: false` objections count for nothing; conceded-without-evidence keeps its severity | F3, F4 | own; mirrors lead.md calibration and the harness's appeal/judge phases (judged arm only) |
| severity-contest.md | Code4rena High/Medium/QA definitions and centralization rules; Sherlock high/medium definitions, replayed-loss note, "likelihood is not considered", trusted-roles note; own rules: impact decides the level, no likelihood discount below Medium, repeated loss counts in total, later admin intervention does not mitigate a permissionless trigger, malicious trusted role out of scope, user input mistakes Low | F4 | docs.code4rena.com/competitions/severity-categorization / public docs / verbatim excerpts with attribution; docs.sherlock.xyz Criteria for Issue Validity IV, V / public docs / verbatim excerpts with attribution; rules 1-7 own (hunt arm only) |
| hunter.md | Map before hunting; sequence tracing across entry points sharing state; push/pull per destination; attack every class and boundary; impact chase; no sound tables, "tried -> outcome" lines | F1, F5, F7 | own; 0xsimao_0xsimao-ai simao-method.md / no license / ideas only; pashov_skills senior-auditor-sop.md / MIT / ideas (hunt arm only) |
| mapper.md | Entry points, units by flow balanced by reading effort, shared state between units, trust boundaries with what each external party can do | F5 | own (hunt arm only) |
| severity.md | Impact x likelihood rubric; repeatable losses add up; a broken invariant or cap is rated by the loss it permits; user loss counts without attacker profit; trusted role lowers severity when honest, documented use avoids the harm; no cited impact and trigger caps at Medium; name the cell | F4 | own; generic severity categorization from public smart-contract contest judging criteria (impact x likelihood, loss vs freeze, trusted-role and external-condition assumptions), rewritten (judged arm only) |

`evidence.md` and `judge.md` exist only here (no `hive/cards` counterpart) and are used
only by `audit-judged.toml`: every judged seat that cites code (reviewers, prover,
skeptic, lead, judge) gets `evidence.md` appended to its cards; the host does not.
`severity.md` is also judged-only: every judged seat, the host included, gets it appended last.

`hunter.md`, `mapper.md` and `severity-contest.md` are used only by `audit-hunt.toml`:
hunters get `hunter.md`, the mapper `mapper.md`, and every hunt seat gets `evidence.md`
and `severity-contest.md` (in place of `severity.md`). They carry generic method and
public severity definitions only, no incident-specific hints.

Not imported anywhere: pashov shared-rules "do not report admin-only / rounding dust",
pashov judging "Do Not Report" and "when torn choose lower", ultrafuzz severity caps,
Archethect hard-negatives blessing "standard" patterns, gebug lending.md :319-341,
any 0xsimao example finding title.
