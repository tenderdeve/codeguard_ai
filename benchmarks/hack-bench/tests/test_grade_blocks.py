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
        ("Medium-High", "medium"),
        ("Low / Medium", "low"),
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


def test_info_and_gas_headings_read_as_informational():
    assert labels("F-1 — Info — event missing F-2 — Gas — cache length") == {
        "F1": "informational",
        "F2": "informational",
    }


def test_composite_severity_on_numbered_heading_and_severity_line():
    assert labels("1. Low (raised from Informational): stale cap 2. Medium-High: drift") == {
        "N1": "low",
        "N2": "medium",
    }
    assert labels("Finding 3 — Cap drift Severity: Low → Medium File: SiloVault.sol") == {
        "F3": "medium"
    }


def test_note_and_gas_in_prose_are_not_a_severity():
    assert labels("F-4 — Gas costs grow with the queue; note that High load is rare") == {
        "F4": "high"
    }
