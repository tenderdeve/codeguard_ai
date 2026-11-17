"""Each incident withholds its own precedents: preflight, and the leak scan after a run."""

from __future__ import annotations

import copy
import json
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import grade
import run
from mcp_bridge import precedent_filter

RESUPPLY_REF = "https://github.com/SunWeb3Sec/DeFiHackLabs/blob/main/src/test/2025-06/ResupplyFi_exp.sol"
LEAKED_OUTPUT = f"match_count: 1\n1. ResupplyFi [score 0.91]\n   Reference: {RESUPPLY_REF}"
CLEAN_OUTPUT = "match_count: 1\n1. Rikkei [score 0.70]\n   Root cause: oracle reset."


def resupply() -> dict:
    return copy.deepcopy(next(i for i in run.all_incidents() if i["id"] == "resupply-2025-head"))


def test_every_incident_withholds_its_own_protocol():
    for incident in run.all_incidents():
        withheld = incident["blind"].get("precedent_exclude")
        assert withheld, incident["id"]
        assert precedent_filter.mentions(incident["name"], withheld), incident["id"]


def test_preflight_fails_when_an_incident_lists_no_precedents(monkeypatch, tmp_path):
    incident = resupply()
    del incident["blind"]["precedent_exclude"]
    monkeypatch.setattr(run, "export_checks", lambda *_a: [])

    def unreachable(*_a):
        raise ConnectionError("bridge down")

    monkeypatch.setattr(run, "bridge_call", unreachable)
    checks = {name: ok for name, ok, _ in run.preflight(incident, tmp_path, desk=False)}
    assert checks["incident lists the precedents to withhold"] is False


@pytest.fixture
def probed(monkeypatch, tmp_path):
    (tmp_path / "lib").mkdir()
    (tmp_path / "lib" / "Dep.sol").write_text("contract Dep { function dep() external {} }")
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Pair.sol").write_text("contract Pair { function borrow(uint a) external {} }")
    monkeypatch.setattr(
        run,
        "_http",
        lambda *_a, **_k: {"matches": [{"name": "ResupplyFi", "external_id": "2025-06-resupplyfi"}]},
    )
    calls: list[dict] = []

    def answer(output: str):
        def bridge_call(tool, arguments):
            calls.append({"tool": tool, **arguments})
            return False, output

        monkeypatch.setattr(run, "bridge_call", bridge_call)

    return tmp_path, calls, answer


def test_precedent_check_passes_when_the_bridge_withholds(probed):
    target, calls, answer = probed
    answer(CLEAN_OUTPUT)
    _, ok, detail = run.precedent_check(resupply(), target)
    assert ok, detail
    assert calls[0]["anchor"] == "src/Pair.sol:borrow"


def test_precedent_check_fails_when_the_bridge_leaks(probed):
    target, _, answer = probed
    answer(LEAKED_OUTPUT)
    _, ok, detail = run.precedent_check(resupply(), target)
    assert not ok and "LEAKS resupply" in detail


def test_precedent_leak_scan_flags_a_planted_excluded_hit(tmp_path):
    transcript = tmp_path / "transcript-prover.jsonl"
    transcript.write_text(
        json.dumps({"tool_result": "read src/ResupplyPair.sol"}) + "\n"
        + json.dumps({"tool_result": LEAKED_OUTPUT}) + "\n"
    )
    bridge_log = tmp_path / "bridge.log"
    bridge_log.write_text(
        "[audit-mcp] repo root /targets/blind/resupply\n"
        "[audit-mcp] precedents withheld 1 (metadata 1, text 0); returned: defi_hacklabs:2022-04-rikkei\n"
    )
    assert grade.precedent_leaks([transcript, bridge_log], ["resupply"]) == {
        "resupply": {str(transcript): 1}
    }
    bridge_log.write_text(
        "[audit-mcp] precedents withheld 0 (metadata 0, text 0); returned: defi_hacklabs:2025-06-resupplyfi\n"
    )
    assert grade.precedent_leaks([bridge_log], ["resupply"]) == {"resupply": {str(bridge_log): 1}}


def test_score_reports_withheld_precedent_leaks(tmp_path, monkeypatch, capsys):
    incident = tmp_path / "incident.toml"
    incident.write_text(
        'id = "x"\nname = "X"\n[blind]\nprecedent_exclude = ["resupply"]\n'
        '[[vectors]]\nid = "H-1"\ntitle = "t"\nfile = "Pair"\nmechanism_any = ["oracle"]\n'
        'min_severity = "high"\n'
    )
    report = tmp_path / "report.md"
    report.write_text("# Report\n\nNo findings.\n")
    bridge_log = tmp_path / "bridge.log"
    bridge_log.write_text("[audit-mcp] precedents withheld 2 (metadata 1, text 1); returned: none\n")
    argv = ["grade.py", str(incident), str(report), "--bridge-log", str(bridge_log)]
    monkeypatch.setattr(sys, "argv", argv)
    grade.main()
    assert "Withheld precedents (resupply) in bridge output and seat traffic: clean" in capsys.readouterr().out

    transcript = tmp_path / "transcript.jsonl"
    transcript.write_text(json.dumps({"tool_result": LEAKED_OUTPUT}))
    monkeypatch.setattr(sys, "argv", [*argv, "--transcripts", str(transcript)])
    grade.main()
    out = capsys.readouterr().out
    assert "seat traffic: LEAKED" in out and "- 'resupply': 1 hits in 1 files" in out
