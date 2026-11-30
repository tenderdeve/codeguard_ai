"""Every incident is kept out of the lessons corpus at ingest and at query."""

from __future__ import annotations

import io
import json
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import hive_rs  # noqa: E402
import run  # noqa: E402

from core.integrations.lessons import exclusion  # noqa: E402
from core.integrations.lessons.c4_reports import Report  # noqa: E402
from mcp_bridge import server  # noqa: E402

INCIDENTS = exclusion.load_incidents(HERE / "incidents")
GENERIC = {
    "title": "Donation inflates share price",
    "pattern": "Share price reads the raw token balance.",
    "preconditions": ["empty vault"],
    "check": "Test a donation before the first deposit.",
    "source_id": "c4:2024-05-acmelend:H-01",
}


def _report(body: str) -> tuple[Report, str]:
    return Report(contest="2024-05-acmelend", url="https://x/report.md", report_date="2024-06-01"), body


def test_forks_and_aliases_of_an_incident_skip_the_report_at_ingest():
    terms = exclusion.ingest_terms(INCIDENTS)
    assert exclusion.report_blocked(*_report("A lending market with an ERC4626 vault."), terms) == []
    for body in (
        "Deposits route into MetaMorpho vaults.",
        "Collateral is a Silo market share.",
        "An adapter for VaultV2 allocators.",
        "Rewards paid in Super-Rare tokens.",
    ):
        assert exclusion.report_blocked(*_report(body), terms), body


def test_leak_markers_do_not_skip_sources_at_ingest():
    terms = exclusion.ingest_terms(INCIDENTS)
    markers = {m for i in INCIDENTS for m in i.get("blind", {}).get("leak_markers", [])}
    generic = sorted(m for m in markers if not exclusion.names_term(m, terms))
    assert generic
    assert exclusion.report_blocked(*_report(" ".join(generic)), terms) == []


@pytest.fixture
def repo(tmp_path, monkeypatch):
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Pair.sol").write_text("contract Pair { function borrow(uint a) external {} }")
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    return tmp_path


@pytest.mark.usefixtures("repo")
@pytest.mark.parametrize("incident", INCIDENTS, ids=[i["id"] for i in INCIDENTS])
def test_lesson_from_an_excluded_source_is_dropped_in_that_incidents_run(monkeypatch, incident):
    stem = min(exclusion.incident_terms(incident), key=len)
    leaked = {**GENERIC, "source_id": f"c4:2024-01-{stem}-v2:H-01", "source_url": f"https://x/{stem}-v2/1"}
    for key, value in run.blind_env(incident).items():
        monkeypatch.setenv(key, value)
    body = json.dumps({"lessons": [leaked, GENERIC]}).encode()
    monkeypatch.setattr(server.urllib.request, "urlopen", lambda *_a, **_k: io.BytesIO(body))
    out = server.tool_recall_lessons({"anchor": "Pair.borrow", "focus": "repay accrues interest"})
    assert leaked["source_id"] not in out
    assert GENERIC["source_id"] in out


@pytest.fixture
def probed(monkeypatch, repo):
    calls: list[dict] = []
    current = exclusion.terms_sha256(INCIDENTS)
    monkeypatch.setattr(run, "_http", lambda *_a, **_k: {"lessons": [{"terms_sha256": current}]})

    def answer(output: str):
        def bridge_call(tool, arguments):
            calls.append({"tool": tool, **arguments})
            return False, output

        monkeypatch.setattr(run, "bridge_call", bridge_call)

    return repo, calls, answer


@pytest.mark.parametrize("incident", INCIDENTS, ids=[i["id"] for i in INCIDENTS])
def test_preflight_lessons_probe_fails_on_any_withheld_term(probed, incident):
    target, calls, answer = probed
    answer("1. Donation inflates share price [c4:2024-05-acmelend:H-01]")
    _, ok, detail = run.lessons_check(incident, target)
    assert ok, detail
    assert calls[0]["tool"] == "recall_lessons" and calls[0]["anchor"] == "src/Pair.sol:borrow"
    for term in exclusion.query_terms(incident):
        answer(f"1. Lesson from {term} [c4:x:H-01]")
        _, ok, detail = run.lessons_check(incident, target)
        assert not ok and "LEAKS" in detail, term


def test_preflight_fails_on_a_corpus_built_for_other_incident_terms(probed, monkeypatch):
    target, _, answer = probed
    answer("No lessons matched.")
    monkeypatch.setattr(run, "_http", lambda *_a, **_k: {"lessons": [{"terms_sha256": "old"}]})
    _, ok, detail = run.lessons_check(INCIDENTS[0], target)
    assert not ok and "rebuild" in detail


def test_run_summary_counts_lesson_calls_and_bridge_lines(tmp_path):
    log = tmp_path / "bridge.log"
    log.write_text(
        "[audit-mcp] lessons shown 2 withheld 1; returned: c4:a:H-01, c4:b:M-01\n"
        "[audit-mcp] lessons shown 0 withheld 3; returned: none\n"
    )
    calls = {"r1": {"mcp__codeguard__recall_lessons": 4, "Read": 9}, "r2": {"Read": 1}}
    assert hive_rs.lesson_stats(log, calls) == {
        "calls_by_seat": {"r1": 4, "r2": 0},
        "lessons_shown": 2,
        "lessons_withheld": 4,
    }
