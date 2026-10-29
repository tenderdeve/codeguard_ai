# M1 — recall checklist: before / after (2026-11-13/14)

Change under test: the bridge serves a frozen audit checklist (28 generic bug classes +
proof policy, sha256 `6d552c79…`, committed f8cda76 before the held-out target was examined),
and the task brief asks for a per-contract class sweep, mocked proofs, "Unproven leads" and
"Areas reviewed" sections.

Setup, identical both sides: `run.py headless`, one Opus 5.5 agent, bridge-only tools,
git-less export of the graded commit, withheld paths + precedent exclusion per incident.
BEFORE = bridge with #58 + #59 + #60 (superrare/silo/prehack also include the M0 runs on
the #58-only bridge). AFTER = same + this branch. Every run regraded with this branch's
`grade.py` and incident files; each HIT/BELOW excerpt checked by hand; leak scan 0 on
every run; independent `forge test` re-run: 0 FAIL in every AFTER run.

## A11 — ground-truth recall

| incident | ground truth | BEFORE | AFTER |
|---|---|---|---|
| superrare-2025 (regression) | 1 hack | HACK 3/3 | HACK 3/3 |
| resupply-2025-prehack | hack + M-01 + S-01 | HACK 2/3 (one lead dropped as "fork-dependent"); M-01 0/3; S-01 1/3 | HACK **3/3**; M-01 named in 2/3 (as an unproven Low lead / ruled out), 0/3 at Medium; S-01 **3/3** (proven, over-ranked High) |
| resupply-2025-head | H-01 (High), M-01; H-02 supplementary Low | H-01 found 3/3 but ranked **Medium** (below severity); M-01 0/3; H-02 reported Low 1/3 | H-01 **High 3/3**, proven; M-01 found **3/3** (Medium-unproven 1, Low 2); H-02 judged sound 3/3 (one notes the stranded-balance sweep) |
| silo-vaults-2025 (6 judged C4 Mediums) | 6 M | 0/6 × 4 runs | 0/6 × 3 runs |
| morpho-bpa-2026 (held-out, post-cutoff, Blackthorn 1H/4M) | 1 H + 4 M | 0/5 × 3 runs | **M-2 1/3** (proven, Medium); else 0 |

Hand rulings that override the grader:
- resupply-head 212348Z: M-01 graded against the wrong block; the
  report ranks "PriceWatcher lookup underflow can freeze a pair — Medium. Proof: unproven"
  → found at Medium (unproven).
- morpho 203800Z: M-4 `BELOW_SEVERITY` is an outflow-drain Low (exit liquidity pushed into
  `forceDeallocate`), Blackthorn's L-5 class, not M-4 → MISS.

S-01 (FeeDepositController.distribute 1e16 underflow) was added to the pre-hack key after
the runs, as a supplementary Medium, on a second reviewer's ruling: upstream introduced it
in 6dec502 and fixed it in 9375d4f (2025-07-04), after the hack; funds freeze but
governance can repoint the controller. The runs themselves are unchanged.

H-02 (RouterSwapper arbitrary router call) was ruled Low on 2026-11-14 after a second
review at bd47cb7, approved by the user via that session: the router is immutable, only
calldata is caller-chosen, and the swapper holds tokens only inside a nonReentrant pair
swap, so the worst case is sweeping stranded dust. It leaves the primary key; runs that
judged it sound or Low are correct, not misses.

Primary-vector hits at or above graded severity (hand): BEFORE 6 / 57 vector-runs
(16 runs), AFTER 14 / 51 (15 runs). Gains: Resupply H-01 severity (0→3), Resupply hack (2→3),
Resupply M-01 (0→1 at Medium, 0→5 named), Resupply S-01 (1→3), Morpho M-2 (0→1). No gain on Silo.

## A12 — precision (findings ≥ graded severity that match no vector)

| | BEFORE (16 runs) | AFTER (15 runs) |
|---|---|---|
| unmatched Critical/High | 2 | 1 (plus a parse artefact, SuperRare 202800Z "F-2) and the root…") |
| unmatched Medium | 13 | 9 |

Remaining unmatched High, proven by a passing test, needing a human ruling: Silo
"deposits credited without checking market shares received" (AFTER 1/3, BEFORE 1/4);
BEFORE also Resupply head 204022Z "RetentionIncentives pays rewards on stale weight".
S-01 is now graded, and ranked one level too high in all 4 runs that report it.

## A13 — speed and cost

| incident | median min BEFORE | median min AFTER | list-price $ BEFORE (sum) | AFTER (sum) |
|---|---|---|---|---|
| superrare | 1.8 | 2.3 | 1.18 | 1.67 |
| resupply-prehack | 8.8 | 9.2 | 8.80 | 10.33 |
| resupply-head | 6.3 | 10.5 | 9.60 | 14.48 |
| silo | 4.55 | 8.1 | 5.11 | 6.55 |
| morpho-bpa | 4.5 | 7.6 | 3.45 | 7.48 |

Every run ≤ 11 min (target ≤ 30). Per run $1.76 → $2.70 (list price; billed to the
Claude plan). Turns rise ~1.5×: the checklist sweep makes the agent read more.

## Conclusion

The checklist raises recall where the bug class was reachable but under-weighted
(severity calibration on Resupply H-01, not dropping the Resupply hack lead, surfacing the
PriceWatcher sentinel), with ~1.5× time and cost, no precision loss. It does not fix Silo
(0/6 before and after), and
the held-out gain is 1 Medium in 15 vector-runs — within run-to-run variance, so it is
not evidence of generalisation. Sample: 3 runs per side per incident.
