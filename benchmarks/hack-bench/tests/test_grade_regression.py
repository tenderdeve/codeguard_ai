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
    results = {r.id: r for r in (grade.grade_vector(v, blocks) for v in incident["vectors"])}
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
