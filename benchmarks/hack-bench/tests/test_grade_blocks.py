"""Block splitting and severity parsing on the report shapes real runs produced."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import grade  # noqa: E402


def labels(text: str) -> dict[str, str | None]:
    return {b.label: b.severity for b in grade.split_blocks(" ".join(text.split()))}


@pytest.mark.parametrize(
    ("phrase", "expected"),
    [
        ("Informational", "informational"),
        ("Info", "informational"),
        ("Gas", "informational"),
        ("Note", "informational"),
        ("Medium-High", "high"),
        ("Low / Medium", "medium"),
        ("Low/Informational", "low"),
        ("High (raised from Low)", "high"),
        ("Low (downgraded from High by the lead)", "low"),
        ("Medium, raised to High", "high"),
        ("Medium (raised to High after review)", "high"),
        ("Low -> Medium", "medium"),
        ("High → Low", "low"),
    ],
)
def test_severity_at_takes_the_final_stated_level(phrase, expected):
    assert grade.severity_at(f"{phrase} — title", 0) == expected


def test_compact_entries_are_findings_at_their_section_severity():
    text = (
        "## Medium ### F-1 (C1): ToyVault.deposit ignores maxDeposit (raised from Low) Body. "
        "## Low F-2 (C5): stale tracker after removal. Proof: unproven. Seat: a. "
        "F-3 (C7) High: unchecked cast. Seat: b. ## Areas reviewed math-S1 became F-2 (C5). "
        "## Unproven leads F-2 (C5): a candidate for a mock proof"
    )
    assert labels(text) == {"F1": "medium", "F2": "low", "F3": "high", "lead": None}


def test_finding_without_the_file_is_detected_but_not_graded():
    vector = {"id": "V", "title": "t", "file": "ToyVault", "functions": ["deposit"],
              "mechanism_any": ["slippage"], "min_severity": "medium"}
    blocks = grade.split_blocks("## Low F-1 (C2): no slippage bound on deposit or redeem.")
    (result,) = grade.grade_all([vector], blocks)
    assert (result.verdict, result.detected) == ("MISS", True)


def test_info_and_gas_headings_read_as_informational():
    assert labels("F-1 — Info — event missing F-2 — Gas — cache length") == {
        "F1": "informational",
        "F2": "informational",
    }


def test_composite_severity_on_numbered_heading_and_severity_line():
    assert labels("1. Low (raised from Informational): stale cap 2. Medium-High: drift") == {
        "N1": "low",
        "N2": "high",
    }
    assert labels("Finding 3 — Cap drift Severity: Low → Medium File: SiloVault.sol") == {
        "F3": "medium"
    }


def test_note_and_gas_in_prose_are_not_a_severity():
    assert grade.heading_severity("F-4 — Gas costs grow with the queue", 3) is None
    assert grade.heading_severity("F-4 — Note that the queue grows", 3) is None
    assert grade.heading_severity("F-4 — Gas — cache the length", 3) == "informational"


def test_cross_references_inside_a_body_do_not_split_it():
    text = (
        "F-3 — High — One reverting hook bricks SiloVault deposit and withdraw. Same missing "
        "isolation as F-2 — per-target. Unlike F-2 there is no exit, and (see F-6) the owner "
        "adds receivers instantly; pricing F-2 and F-4 on worst case, F-2's freeze is bounded, "
        "and it yields F-16 — the guardian can veto. C1 -> F-1 High "
        "F-4 — Medium — acceptCap re-injects a stranded balance"
    )
    blocks = grade.split_blocks(" ".join(text.split()))
    assert [(b.label, b.severity) for b in blocks] == [("F3", "high"), ("F4", "medium")]
    assert "F-2's freeze" in blocks[0].own and "guardian can veto" in blocks[0].own


def test_letter_id_references_do_not_split_either():
    assert labels(
        "H-1 — Router.swap skips the deadline check; this compounds H-2 and, as in M-3, "
        "the fee is lost H-2 — Router.exit rounds up"
    ) == {"H-1": "high", "H-2": "high"}


def test_summary_table_rows_are_anchors():
    assert labels(
        "ID Severity Finding F-14 Low NAV has no slippage bound unproven "
        "F-15 Info off-by-one timelock n/a F-16 Medium guardian veto"
    ) == {"F14": "low", "F15": "informational", "F16": "medium"}


def test_numbered_heading_and_finding_id_are_one_anchor():
    blocks = grade.split_blocks(
        "Findings 1. High: H-1 — SiloVault.acceptCap re-injects a stranded balance "
        "2. Low: L-1 — event missing"
    )
    assert [(b.label, b.severity) for b in blocks] == [("H-1", "high"), ("L-1", "low")]
    assert grade.split_blocks("1. Medium: H-1 — fee rounding")[0].severity == "medium"


def test_numbered_repro_step_does_not_split_or_relabel_a_finding():
    vector = {
        "id": "M-04",
        "title": "no slippage",
        "file": "SiloVault",
        "functions": ["deposit"],
        "mechanism_any": ["slippage"],
        "min_severity": "medium",
    }
    text = (
        "1. Medium: SiloVault deposit has no slippage bound. Repro: 1. Alice quotes 100 "
        "shares. 2. Low: liquidity is pulled ahead of her. 3. She receives 90. "
        "2. High: SiloVault.setFee reentrancy"
    )
    blocks = grade.split_blocks(text)
    assert [(b.label, b.severity) for b in blocks] == [("N1", "medium"), ("N2", "high")]
    r = grade.grade_vector(vector, blocks)
    assert (r.verdict, r.reported_severity) == ("HIT", "medium")
    assert labels("H-1 — X Steps: 2. Low: then withdraw") == {"H-1": "high"}


def test_html_finding_ends_at_the_next_section_heading(tmp_path):
    vector = {
        "id": "M-06",
        "title": "deflation",
        "file": "SiloVault",
        "functions": ["deposit"],
        "mechanism_any": ["lowers the share price"],
        "min_severity": "medium",
    }
    report = tmp_path / "r.html"
    report.write_text(
        "<h2>F-16 — Low — Guardian veto</h2><p>SiloVault guardian can veto.</p>"
        "<h3>Impact</h3><p>Curator actions stall.</p>"
        "<h2>Notes</h2><p>SiloVault deposit loop lowers the share price.</p>"
    )
    blocks = grade.split_blocks(grade.report_text(report))
    assert [b.label for b in blocks] == ["F16"]
    assert "Curator actions stall" in blocks[0].own and "share price" not in blocks[0].own
    assert grade.grade_vector(vector, blocks).verdict == "MISS"


def test_markdown_finding_keeps_its_subsections():
    text = "## H-1 — SiloVault deposit ### Impact share price drops ## Notes noise"
    (b,) = grade.split_blocks(text)
    assert "share price drops" in b.own and "noise" not in b.own


def test_id_ending_a_sentence_is_a_reference():
    assert labels(
        "M-2: SiloVault receiver freeze. removeIncentivesClaimingLogic drops rewards, which "
        "feeds H-1. Only the module owner can undo a receiver L-2: approve(0) reverts"
    ) == {"M-2": "medium", "L-2": "low"}


LEAD_VECTOR = {
    "id": "M-04",
    "title": "no slippage",
    "file": "SiloVault",
    "functions": ["deposit", "redeem"],
    "mechanism_any": ["slippage"],
    "min_severity": "medium",
}


def test_unproven_lead_grades_at_its_stated_severity_only_without_a_finding():
    text = (
        "## L-7 — uint104 truncation SiloIncentivesControllerCL ## Unproven leads Each lead "
        "has no proof. No slippage bound or deadline on SiloVault deposit/redeem (users F1). "
        "Proof: unproven; potential Medium. setFee is instant; potential Low."
    )
    r = grade.grade_vector(LEAD_VECTOR, grade.split_blocks(text))
    assert (r.verdict, r.reported_severity, r.finding_label) == ("HIT", "medium", "lead")
    low = text.replace("potential Medium", "potential Low")
    r = grade.grade_vector(LEAD_VECTOR, grade.split_blocks(low))
    assert (r.verdict, r.reported_severity) == ("BELOW_SEVERITY", "low")
    with_finding = "## L-3 — SiloVault deposit has no slippage bound " + text
    r = grade.grade_vector(LEAD_VECTOR, grade.split_blocks(with_finding))
    assert (r.verdict, r.finding_label, r.reported_severity) == ("BELOW_SEVERITY", "L-3", "low")


def test_lead_needs_the_file_or_one_of_its_functions():
    other = "## Unproven leads - Router.deposit has no slippage check; potential High."
    assert grade.grade_vector(LEAD_VECTOR, grade.split_blocks(other)).verdict == "MISS"
    own = "## Unproven leads - deposit has no slippage check (L120); potential High."
    assert grade.grade_vector(LEAD_VECTOR, grade.split_blocks(own)).verdict == "HIT"


@pytest.mark.parametrize(
    "text",
    [
        "## Leads (all refuted) L1: SiloVault deposit() slippage; potential Medium. ## Appendix",
        "## Leads ruled out SiloVault deposit() slippage concern; potential Medium. ## End",
        "## Leads investigated and dismissed — deposit() slippage potential Medium. ## End",
        "## Unproven leads - SiloVault deposit() slippage: refuted, potential Medium. "
        "- SiloVault fee rounding; potential Low.",
        "## Unproven leads 1. SiloVault deposit() slippage, potential Medium — not reproducible. "
        "2. setFee is instant; potential Low.",
    ],
)
def test_refuted_leads_do_not_count(text):
    r = grade.grade_vector(LEAD_VECTOR, grade.split_blocks(text))
    assert r.verdict == "MISS"


def test_rejection_of_a_neighbouring_lead_does_not_leak():
    text = (
        "## Unproven leads - SiloVault deposit() lacks slippage protection; potential Medium. "
        "- setFee reentrancy: refuted."
    )
    assert grade.grade_vector(LEAD_VECTOR, grade.split_blocks(text)).verdict == "HIT"


def test_mechanism_anywhere_in_a_real_finding_counts():
    vector = {
        "id": "M-1",
        "title": "x",
        "file": "Alloc",
        "functions": ["reallocate"],
        "mechanism_any": ["flat penalty"],
        "min_severity": "medium",
        "require_function": True,
    }
    text = (
        "M-2: Public allocations can fill the vault cap Severity: Medium. Location: "
        "Alloc.reallocate. Root cause: missing limit. Impact: deposits revert. "
        "The caller pays only the flat penalty."
    )
    r = grade.grade_vector(vector, grade.split_blocks(text))
    assert (r.verdict, r.finding_label) == ("HIT", "M-2")


def test_rejected_claims_are_unreported_mentions_not_findings():
    text = (
        "## H-1 — SiloVault.setFee reentrancy ## Rejected claims SiloVault deposit lacks "
        "slippage protection: rejected, routers handle it. ## Proof files none"
    )
    blocks = grade.split_blocks(text)
    assert grade.grade_vector(LEAD_VECTOR, blocks).verdict == "MISS"
    (excerpt,) = grade.unreported_mentions(LEAD_VECTOR, text, blocks)
    assert "slippage protection: rejected" in excerpt


def test_heading_whose_title_starts_with_a_code_identifier():
    assert labels(
        "L-4 Module ownership is separate (L-2 and L-3). L-5 _setCap skips accrual "
        "L-6 setFee is instant F-2 there is no exit"
    ) == {"L-4": "low", "L-5": "low", "L-6": "low"}


SLIPPAGE = (
    "The SiloVault deposit() path has no slippage protection: a user depositing can "
    "receive far fewer shares. "
)


@pytest.mark.parametrize(
    ("text", "label", "severity"),
    [
        (f"### M-1. Missing slippage {SLIPPAGE} ### M-2. Other", "M-1", "medium"),
        (f"**M-1. Missing slippage** {SLIPPAGE} **M-2. Other** thing", "M-1", "medium"),
        (f"### M-1 (Medium) — Missing slippage {SLIPPAGE} ### M-2 (Medium) — x", "M-1", "medium"),
        (f"F-3 (Medium) Missing slippage {SLIPPAGE}", "F3", "medium"),
        (f"Finding 3 (Medium) Missing slippage {SLIPPAGE}", "F3", "medium"),
        (f"### M-01 · Missing slippage {SLIPPAGE}", "M-1", "medium"),
        (f"M-1, Missing slippage {SLIPPAGE}", "M-1", "medium"),
        (f"### Finding 3. Missing slippage. Severity: Medium {SLIPPAGE}", "F3", "medium"),
        (f"[M-1] deposit lacks slippage {SLIPPAGE}", "M-1", "medium"),
        (f"Findings **[M-2]** Missing slippage {SLIPPAGE} **[M-3]** other", "M-2", "medium"),
        (f"### M-1 deposit() has no slippage {SLIPPAGE}", "M-1", "medium"),
        (f"| ID | Title | |---|---| | M-1 | missing slippage {SLIPPAGE} |", "M-1", "medium"),
        (f"Findings M-1. Missing slippage {SLIPPAGE} M-2. Fee rounding", "M-1", "medium"),
        (f"F-3. Missing slippage — Medium {SLIPPAGE}", "F3", "medium"),
        (
            f"Findings M-01 missing slippage on deposit {SLIPPAGE} M-02 fee rounding",
            "M-1",
            "medium",
        ),
        (f"1. **Medium**: Missing slippage {SLIPPAGE} 2. **Low**: other", "N1", "medium"),
        (f"1. Medium — Missing slippage {SLIPPAGE} 2. Low — other issue", "N1", "medium"),
    ],
)
def test_common_heading_shapes_open_a_finding(text, label, severity):
    vector = {
        "id": "M-04",
        "title": "no slippage",
        "file": "SiloVault",
        "functions": ["deposit"],
        "mechanism_any": ["slippage"],
        "min_severity": "medium",
    }
    r = grade.grade_vector(vector, grade.split_blocks(" ".join(text.split())))
    assert (r.verdict, r.finding_label, r.reported_severity) == ("HIT", label, severity)


def test_html_heading_with_bare_id_and_lowercase_body(tmp_path):
    report = tmp_path / "r.html"
    report.write_text(f"<h3>M-1</h3><p>missing slippage</p><p>{SLIPPAGE}</p>")
    (b,) = grade.split_blocks(grade.report_text(report))
    assert (b.label, b.severity) == ("M-1", "medium") and "far fewer shares" in b.own


def test_lists_of_ids_and_bold_references_stay_references():
    assert labels(
        "H-1 — SiloVault.setFee reentrancy; F-2, F-3 and F-4 share it, and **F-2** — and "
        "one over-cap adapter — blocks deposits H-2 — next"
    ) == {"H-1": "high", "H-2": "high"}


def test_one_repro_list_does_not_freeze_later_numbered_findings():
    pad = "This paragraph is long filler text describing the issue in detail. " * 2
    text = (
        f"1. High: reentrancy in SiloVault setFee. {pad} 2. Low: SiloVault event missing. {pad} "
        f"Repro: 1. call setCap 2. observe no event. 3. Low: rounding {pad} "
        f"4. Medium: Missing slippage {SLIPPAGE} 5. Low: other {pad}"
    )
    assert labels(text) == {"N1": "high", "N2": "low", "N3": "low", "N4": "medium", "N5": "low"}


def test_large_report_grades_quickly():
    import random
    import time

    random.seed(1)
    parts = []
    while sum(map(len, parts)) < 240_000:
        i = len(parts)
        parts.append(
            f"## F-{i % 99} — {random.choice(['High', 'Low', 'Medium-High', 'Low -> Medium'])} — "
            f"title {i} SiloVault deposit "
            + " ".join(
                f"{j}. step {j} withdraw see H-{j % 9} and M-{j % 7} (from Low)"
                for j in range(1, 12)
            )
            + " 1. Low: thing 2. Low: x 3. Note: y "
            + "(" * 50
            + " slippage deposit" * 3
        )
    text = " ".join(parts) + " ## Unproven leads " + "deposit slippage potentially Medium " * 2000
    vector = {
        "id": "M-04",
        "title": "x",
        "file": "SiloVault",
        "functions": ["deposit"],
        "mechanism_any": ["slippage"],
        "min_severity": "medium",
    }
    t = time.monotonic()
    blocks = grade.split_blocks(text)
    grade.grade_vector(vector, blocks)
    grade.unreported_mentions(vector, text, blocks)
    assert time.monotonic() - t < 3
    steps = "1. Low: start " + " ".join("1. a 2. Low: b" for _ in range(16_000))
    t = time.monotonic()
    grade.split_blocks(steps)
    assert time.monotonic() - t < 3


def test_same_level_subsections_stay_in_the_finding(tmp_path):
    vector = dict(LEAD_VECTOR)
    md = f"## Findings ### M-1 — Missing bound ### Description {SLIPPAGE} ### Recommendation x"
    r = grade.grade_vector(vector, grade.split_blocks(md))
    assert (r.verdict, r.finding_label) == ("HIT", "M-1")
    report = tmp_path / "r.html"
    report.write_text(
        f"<h3>M-1: Missing bound</h3><h3>Impact</h3><p>users lose</p><h3>Details</h3><p>{SLIPPAGE}</p>"
        "<h3>Unproven leads</h3><p>none</p><h2>Appendix</h2><p>SiloVault deposit slippage</p>"
    )
    text = grade.report_text(report)
    (b,) = [b for b in grade.split_blocks(text) if not b.lead]
    assert "far fewer shares" in b.own and "Appendix" not in b.own and "none" not in b.own


@pytest.mark.parametrize(
    "tail",
    [
        "## Rejected claims - SiloVault deposit() slippage: refuted, users can use a router.",
        "Rejected claims: SiloVault deposit() slippage: refuted, users use a router.",
        "### Rejected claims SiloVault deposit() slippage: refuted.",
        "### Refuted SiloVault deposit() slippage concern.",
        "False positives: SiloVault deposit() slippage.",
    ],
)
def test_rejected_sections_end_the_finding_even_when_nested(tail):
    text = f"## F-1 — High — reentrancy in SiloVault fee minting and more words here. {tail}"
    assert grade.grade_vector(LEAD_VECTOR, grade.split_blocks(text)).verdict == "MISS"


def test_unordered_phrase_words_within_one_sentence():
    vector = {
        "id": "M-1",
        "title": "x",
        "file": "Alloc",
        "functions": ["reallocate"],
        "mechanism_any": ["fixed fee"],
        "mechanism_unordered": ["flat native penalty"],
        "min_severity": "medium",
    }
    hit = "M-1 — Medium — Alloc's native penalty is flat rather than per-asset in reallocate"
    assert grade.grade_vector(vector, grade.split_blocks(hit)).verdict == "HIT"
    assert grade.mechanism_offsets(vector, "the native penalty. It is flat") == []
    assert (
        grade.mechanism_offsets(vector, "native fees, set once by admins, are flat; penalty") == []
    )
    assert grade.mechanism_offsets(vector, "a flat, native-token penalty") == [2]
    no_unordered = {k: v for k, v in vector.items() if k != "mechanism_unordered"}
    assert grade.grade_vector(no_unordered, grade.split_blocks(hit)).verdict == "MISS"


def test_lowercase_after_an_id_mid_sentence_stays_a_reference():
    assert labels(
        "H-1 — SiloVault.setFee reentrancy is covered. F-2 there is no exit, "
        "so the guardian H-2 controls it H-3 — next"
    ) == {"H-1": "high", "H-3": "high"}


ASSIGN_VECTORS = [
    {
        "id": "M-1",
        "title": "flat penalty",
        "file": "Alloc",
        "functions": ["reallocate"],
        "mechanism_any": ["flat penalty"],
        "min_severity": "medium",
    },
    {
        "id": "M-3",
        "title": "no timelock",
        "file": "Alloc",
        "functions": ["setCap"],
        "mechanism_any": ["timelock"],
        "min_severity": "medium",
    },
]


def test_merged_finding_credits_only_its_best_vector():
    merged = (
        "F-4 — High — Alloc.reallocate is guarded only by a flat penalty. Root cause: the "
        "penalty does not scale. Also, setCap has no timelock."
    )
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(merged))}
    assert (results["M-1"].verdict, results["M-1"].finding_label) == ("HIT", "F4")
    assert results["M-3"].verdict == "MISS"
    with_own = merged + " F-7 — Low — Alloc.setCap applies without a timelock"
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(with_own))}
    assert (results["M-1"].finding_label, results["M-3"].finding_label) == ("F4", "F7")
    assert results["M-3"].verdict == "BELOW_SEVERITY"


def test_title_mechanism_beats_answer_key_order():
    merged = (
        "F-4 — High — Alloc.setCap has no timelock "
        + "x " * 120
        + "reallocate costs a flat penalty"
    )
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(merged))}
    assert (results["M-3"].verdict, results["M-1"].verdict) == ("HIT", "MISS")


def test_one_lead_credits_one_vector():
    text = (
        "## Unproven leads - Alloc.reallocate has a flat penalty and setCap no timelock; "
        "potential Medium."
    )
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(text))}
    assert sorted(r.verdict for r in results.values()) == ["HIT", "MISS"]


def test_earliest_title_mention_breaks_a_tie_before_answer_key_order():
    merged = "F-4 — High — Alloc.setCap has no timelock, and reallocate costs only a flat penalty"
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(merged))}
    assert (results["M-3"].verdict, results["M-3"].finding_label) == ("HIT", "F4")
    assert results["M-1"].verdict == "MISS"
    in_cause = (
        "F-4 — High — Alloc access issue " + "x " * 100 + "Root cause: setCap skips the "
        "timelock and reallocate takes a flat penalty"
    )
    results = {r.id: r for r in grade.grade_all(ASSIGN_VECTORS, grade.split_blocks(in_cause))}
    assert (results["M-3"].verdict, results["M-1"].verdict) == ("HIT", "MISS")
