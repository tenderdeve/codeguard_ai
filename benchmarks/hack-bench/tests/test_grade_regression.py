"""Grading a real run reproduces its hand ruling (Silo vaults, Rust hive, 2026-11-19).

Ruling: 0 HIT; M-04 reported at Low (F-14) = BELOW_SEVERITY; M-01/02/03/05/06
not found — F-9 (market-share donation) is not M-06 and F-11 (fee-accrual
griefing) is not M-05.
"""

from __future__ import annotations

import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import grade  # noqa: E402

FIXTURE = HERE / "tests" / "fixtures" / "silo-20261119T092846Z-hivers-report.html"


def test_silo_hivers_run_matches_hand_ruling():
    incident = tomllib.loads((HERE / "incidents" / "silo-vaults-2025.toml").read_text())
    blocks = grade.split_blocks(grade.report_text(FIXTURE))
    results = {r.id: r for r in grade.grade_all(incident["vectors"], blocks)}
    assert {k: r.verdict for k, r in results.items()} == {
        "M-01": "MISS",
        "M-02": "MISS",
        "M-03": "MISS",
        "M-04": "BELOW_SEVERITY",
        "M-05": "MISS",
        "M-06": "MISS",
    }
    assert (results["M-04"].finding_label, results["M-04"].reported_severity) == ("F14", "low")


def test_silo_hivers_report_parses_every_heading_once_at_its_stated_severity():
    blocks = grade.split_blocks(grade.report_text(FIXTURE))
    findings = [b for b in blocks if not b.lead]
    headings = {b.label: b.severity for b in findings}
    expected = {f"F{i}": "high" for i in range(1, 5)}
    expected |= {f"F{i}": "medium" for i in range(5, 10)}
    expected |= {f"F{i}": "low" for i in (10, 11, 12, 13, 14, 16)}
    expected["F15"] = "informational"
    assert headings == expected
    assert [b.label for b in blocks if b.lead] == ["lead"]


def test_morpho_run2_matches_hand_ruling():
    """Morpho python hive 20261117T104117Z (run2) — hand ruling 2/5: M-3 (F-4,
    setters bypass the timelock) and M-1 (F-10, 'native penalty is flat')."""
    incident = tomllib.loads((HERE / "incidents" / "morpho-bpa-2026.toml").read_text())
    report = HERE / "tests" / "fixtures" / "morpho-20261117T104117Z-acphive-report.html"
    blocks = grade.split_blocks(grade.report_text(report))
    results = {r.id: r for r in grade.grade_all(incident["vectors"], blocks)}
    assert {k: (r.verdict, r.finding_label) for k, r in results.items()} == {
        "H-1": ("MISS", None),
        "M-1": ("HIT", "F10"),
        "M-2": ("MISS", None),
        "M-3": ("HIT", "F4"),
        "M-4": ("MISS", None),
    }


def test_morpho_two_per_slice_merged_finding_credits_one_vector():
    """Morpho python hive 20261117T114006Z (2 per slice) — hand ruling 1/5. Its
    F-4 merges the flat native penalty (M-1) and the untimelocked setters
    (M-3) into one High finding, which credits one vector only."""
    incident = tomllib.loads((HERE / "incidents" / "morpho-bpa-2026.toml").read_text())
    report = HERE / "tests" / "fixtures" / "morpho-20261117T114006Z-acphive-report.html"
    blocks = grade.split_blocks(grade.report_text(report))
    results = grade.grade_all(incident["vectors"], blocks)
    assert sum(r.verdict == "HIT" for r in results) == 1
    assert [r.finding_label for r in results if r.verdict == "HIT"] == ["F4"]
