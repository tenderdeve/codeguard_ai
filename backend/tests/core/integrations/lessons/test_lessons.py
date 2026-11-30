"""Code4rena report split, generic-wording guard, dedupe and the build loop."""

from __future__ import annotations

import json

import pytest

from core.integrations.lessons import exclusion, extract, index
from core.integrations.lessons.c4_reports import parse_report
from scripts import build_audit_lessons as build

REPORT = """---
sponsor: "Acme Lend"
slug: "2024-05-acmelend"
date: "2024-06-01"
title: "Acme Lend Core"
---

# Overview

Wardens and scope.

# High Risk Findings (1)
## [[H-01] Donation inflates `AcmeVault` share price](https://github.com/code-423n4/2024-05-acmelend-findings/issues/7)

First depositor donates to inflate the share price.

### Recommended Mitigation Steps

Use virtual shares.

# Medium Risk Findings (2)
## [[M-01] Stale price accepted](https://github.com/code-423n4/2024-05-acmelend-findings/issues/9)

Oracle answer is never checked for staleness.

## [[M-02] Fee rounds to zero](https://github.com/code-423n4/2024-05-acmelend-findings/issues/11)

Small amounts pay no fee.

# Low Risk and Non-Critical Issues
## [L-01] Missing event

Not a lesson.
"""

GENERIC = {
    "title": "First-deposit donation inflates vault share price",
    "pattern": "An empty vault prices shares from its token balance, so a direct transfer moves the price.",
    "preconditions": ["share price reads balanceOf", "no virtual shares or dead shares"],
    "check": "Read how totalAssets is computed and test a donation before the first deposit.",
}


def _report():
    return parse_report(REPORT, "2024-05-acmelend", "https://example/report.md", "2024-06-01")


def test_report_splits_into_high_and_medium_findings_only():
    report = _report()
    assert [f.id for f in report.findings] == ["H-01", "M-01", "M-02"]
    assert [f.severity for f in report.findings] == ["high", "medium", "medium"]
    h01 = report.findings[0]
    assert h01.title == "Donation inflates `AcmeVault` share price"
    assert h01.url.endswith("/issues/7")
    assert "virtual shares" in h01.body
    assert "Not a lesson" not in report.findings[-1].body
    assert report.sponsor == "Acme Lend"


def test_guard_rejects_a_lesson_naming_its_source():
    report = _report()
    assert exclusion.names_source(GENERIC, report) == []
    for leak in ("Acme Lend lets a donor inflate shares", "AcmeVault prices shares", "acmelend vault"):
        assert exclusion.names_source({**GENERIC, "pattern": leak}, report), leak


def test_guard_ignores_the_source_id():
    lesson = {**GENERIC, "source_id": "c4:2024-05-acmelend:H-01"}
    assert exclusion.names_source(lesson, _report()) == []


def test_near_identical_lessons_are_deduped():
    kept = [("c4:a:H-01", [1.0, 0.0, 0.1])]
    assert index.duplicate_of([0.99, 0.01, 0.1], kept) == "c4:a:H-01"
    assert index.duplicate_of([0.0, 1.0, 0.0], kept) is None


def test_cli_output_is_parsed_from_structured_output_or_result():
    structured = json.dumps({"structured_output": GENERIC, "total_cost_usd": 0.02})
    assert extract.parse_cli_output(structured) == (GENERIC, 0.02)
    as_text = json.dumps({"result": json.dumps(GENERIC), "total_cost_usd": 0.01})
    assert extract.parse_cli_output(as_text)[0] == GENERIC
    with pytest.raises(extract.ExtractionError):
        extract.parse_cli_output(json.dumps({"is_error": True, "result": "rate limited"}))
    with pytest.raises(extract.ExtractionError, match="missing check"):
        extract.parse_cli_output(json.dumps({"structured_output": {**GENERIC, "check": ""}}))


def test_cli_runs_without_an_api_key(monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-test")
    assert "ANTHROPIC_API_KEY" not in extract._subscription_env()
    assert "--bare" not in extract.cli_command("claude")


def _entries(tmp_path, *dates):
    entries = []
    for n, date in enumerate(dates):
        contest = f"2024-0{n + 1}-acmelend"
        (tmp_path / "raw").mkdir(exist_ok=True)
        (tmp_path / "raw" / f"{contest}.md").write_text(REPORT)
        entries.append({"contest": contest, "url": f"https://x/{contest}.md", "report_date": date})
    return entries


def test_manifest_entries_on_or_after_cutoff_are_refused(tmp_path):
    plan = build.plan_reports(_entries(tmp_path, "2024-06-01", "2025-03-01"), "2025-03-01", [], tmp_path)
    assert [r.contest for r in plan.reports] == ["2024-01-acmelend"]
    assert "not before cutoff" in plan.skipped[0][1]


def test_report_naming_an_ingest_term_is_skipped(tmp_path):
    plan = build.plan_reports(_entries(tmp_path, "2024-06-01"), "2025-03-01", ["acme"], tmp_path)
    assert plan.reports == [] and "acme" in plan.skipped[0][1]


def test_extract_stops_at_budget_and_resumes(tmp_path, monkeypatch):
    plan = build.plan_reports(_entries(tmp_path, "2024-06-01"), "2025-03-01", [], tmp_path)
    lessons = iter([GENERIC, {**GENERIC, "pattern": "AcmeVault breaks"}, GENERIC])

    def fake_extract(report, finding):
        lesson = {**next(lessons), "source_id": extract.source_id(report, finding)}
        return extract.Extraction(lesson=lesson, cost_usd=0.6)

    monkeypatch.setattr(build.extract, "extract_lesson", fake_extract)
    state = build.run_extract(plan, [], tmp_path, limit=None, budget_usd=1.0)
    assert state["done"] == {"c4:2024-01-acmelend:H-01": "kept", "c4:2024-01-acmelend:M-01": "names_source:AcmeVault"}
    state = build.run_extract(plan, [], tmp_path, limit=None, budget_usd=2.0)
    assert state["done"]["c4:2024-01-acmelend:M-02"] == "kept"
    assert len(build._read_jsonl(tmp_path / "candidates.jsonl")) == 2
