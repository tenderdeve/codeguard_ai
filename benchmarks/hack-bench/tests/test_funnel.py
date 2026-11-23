"""Stage-loss funnel on synthetic python-hive, Rust-hive and headless run dirs."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import funnel  # noqa: E402

INCIDENT = """
id = "toy"
name = "Toy vault"

[[vectors]]
id = "V-1"
title = "deposit has no slippage bound"
file = "ToyVault"
functions = ["deposit", "redeem"]
mechanism_any = ["slippage"]
min_severity = "medium"

[[vectors]]
id = "V-2"
title = "zero approval reverts on removal"
file = "ToyVault"
functions = ["setCap"]
mechanism_any = ["zero-value approv"]
min_severity = "medium"

[[vectors]]
id = "V-3"
title = "fee shares minted after rewards"
file = "ToyVault"
functions = ["_update"]
mechanism_any = ["minted after"]
min_severity = "medium"
require_function = true

[[vectors]]
id = "V-4"
title = "rounding drains the vault"
file = "ToyVault"
functions = ["withdraw"]
mechanism_any = ["rounding loss accumulat"]
min_severity = "medium"
"""

BLIND_MATH = (
    "## FUNCTIONS\nToyVault: deposit/redeem, slippage-free by design\n\n"
    "## FOUND\n\n**1. ToyVault.deposit has no slippage bound (Medium)**\n"
    "File: ToyVault.sol. deposit takes no minShares.\n\n"
    "## CHECKED-SOUND\n- ToyVault.setCap | class 3 | a token reverting on zero-value approve is "
    "handled by forceApprove\n"
)
BLIND_USERS = (
    "## FOUND\n\n**1. ToyVault._update: fee shares are minted after rewards are claimed "
    "(Severity: Medium)**\nFile: ToyVault.sol\n"
)
OBJECTION = "Re your FOUND 1: ToyVault._update — fee shares minted after rewards is harmless, Low."
LEDGER = [
    {
        "id": "C1",
        "title": "No slippage bound on deposit/redeem",
        "author": "math",
        "seq": 3,
        "severity": "Medium",
        "supported_by": ["users"],
        "objected_by": [],
        "objection_answered": True,
        "proof": "PASS",
    }
]
REPORT_MD = (
    "# Toy audit\n\n## F-1 — Low — ToyVault.deposit has no slippage bound\n"
    "File: ToyVault.sol deposit\n\n## F-2 — High — unrelated\nOther.sol\n"
)


def room_rows(with_re: bool) -> list[dict]:
    rows = [
        {"seq": 1, "seat": "lead", "kind": "brief", "body": "Audit ToyVault", "at": 1.0, "to": []},
        {
            "seq": 2,
            "seat": "system",
            "kind": "system",
            "body": "Blind round started for: math, users.",
            "at": 1.0,
            "to": [],
        },
        {"seq": 3, "seat": "math", "kind": "post", "body": BLIND_MATH, "at": 2.0, "to": []},
        {"seq": 4, "seat": "users", "kind": "post", "body": BLIND_USERS, "at": 2.0, "to": []},
        {
            "seq": 5,
            "seat": "system",
            "kind": "system",
            "body": "Blind round complete: every blind seat has posted. The room is open.",
            "at": 3.0,
            "to": [],
        },
        {"seq": 6, "seat": "math", "kind": "object", "body": OBJECTION, "at": 4.0, "to": ["users"]},
        {
            "seq": 7,
            "seat": "users",
            "kind": "answer",
            "body": "Conceded, dropping it.",
            "at": 5.0,
            "to": ["math"],
        },
    ]
    if with_re:
        rows[6]["re"] = [6]
    return rows


def write_run(root: Path, layout: str) -> Path:
    run = root / layout
    run.mkdir()
    (run / "incident.toml").write_text(INCIDENT)
    if layout == "python":
        (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in room_rows(False)))
        (run / "ledger.json").write_text(json.dumps(LEDGER))
        (run / "report.md").write_text(REPORT_MD)
    elif layout == "rust":
        hive = run / "hive"
        hive.mkdir()
        (hive / "room.jsonl").write_text("\n".join(json.dumps(r) for r in room_rows(True)))
        (hive / "ledger.json").write_text(json.dumps(LEDGER))
        (hive / "events.jsonl").write_text(json.dumps({"event": "run_start", "fields": {}}))
        html = REPORT_MD.replace("## ", "<h2>").replace("\n\n", "</h2>\n")
        (run / "toy-audit.html").write_text(f"<html><body>{html}</body></html>")
    else:
        (run / "final-message.md").write_text(REPORT_MD)
    return run


def table(run: Path) -> dict[str, dict]:
    import tomllib

    incident = tomllib.loads((run / "incident.toml").read_text())
    rows, stages = funnel.build(run, incident, funnel.find_report(run))
    return {"stages": stages} | {r.id: r for r in rows}


def check_hive_layout(run: Path):
    t = table(run)
    assert t["stages"] == ["blind", "room", "ledger", "report"]
    v1, v2, v3, v4 = t["V-1"], t["V-2"], t["V-3"], t["V-4"]

    assert v1.status == "BELOW_SEVERITY"
    assert (v1.first_stage, v1.raised_by) == ("blind", "math")
    assert v1.stages["blind"][0].severity == "medium"
    (entry,) = v1.stages["ledger"]
    assert (entry.source, entry.severity, entry.proof, entry.supported_by) == (
        "ledger:C1",
        "medium",
        "PASS",
        ["users"],
    )
    assert v1.lost_at == "severity: report low < medium"

    assert v2.status == "JUDGED_SOUND"
    assert v2.lost_at == "blind (judged sound)"

    assert v3.status == "NOTICED_DROPPED"
    assert [(m.seat, m.kind, m.severity) for m in v3.stages["blind"]] == [
        ("users", "post", "medium")
    ]
    assert [(m.seat, m.kind, m.severity) for m in v3.stages["room"]] == [("math", "object", "low")]
    assert v3.lost_at == "ledger"

    assert (v4.status, v4.lost_at) == ("MISS", "never surfaced")


def test_python_hive_room(tmp_path):
    check_hive_layout(write_run(tmp_path, "python"))


def test_rust_hive_room_under_hive_dir(tmp_path):
    check_hive_layout(write_run(tmp_path, "rust"))


def test_headless_run_has_report_stage_only(tmp_path):
    t = table(write_run(tmp_path, "headless"))
    assert t["stages"] == ["report"]
    assert t["V-1"].status == "BELOW_SEVERITY"
    assert t["V-3"].status == "MISS"


def test_cli_writes_funnel_files_to_out_dir(tmp_path):
    run = write_run(tmp_path, "rust")
    out = tmp_path / "out"
    subprocess.run(
        [sys.executable, str(HERE / "funnel.py"), str(run), "--out-dir", str(out)],
        check=True,
        capture_output=True,
    )
    assert "| V-3 | NOTICED_DROPPED |" in (out / "FUNNEL.md").read_text()
    data = json.loads((out / "funnel.json").read_text())
    assert [v["status"] for v in data["vectors"]] == [
        "BELOW_SEVERITY",
        "JUDGED_SOUND",
        "NOTICED_DROPPED",
        "MISS",
    ]
    assert not (run / "FUNNEL.md").exists()


def test_function_must_be_an_identifier_near_the_mechanism():
    vector = {"file": "ToyVault", "functions": ["withdraw"], "mechanism_any": ["slippage"]}
    assert funnel.matches(vector, "ToyVault.withdraw has no slippage bound")
    assert not funnel.matches(vector, "ToyVault.maxWithdraw has no slippage bound")
    far = "ToyVault.withdraw is fine. " + "x " * 400 + "slippage elsewhere"
    assert not funnel.matches(vector, far)


def test_grade_noticed_column_from_run_dir(tmp_path):
    run = write_run(tmp_path, "python")
    out = tmp_path / "score.json"
    subprocess.run(
        [
            sys.executable,
            str(HERE / "grade.py"),
            str(run / "incident.toml"),
            str(run / "report.md"),
            "--run-dir",
            str(run),
            "--json",
            str(out),
        ],
        check=True,
        capture_output=True,
    )
    vectors = {v["id"]: v for v in json.loads(out.read_text())["vectors"]}
    assert {k: (v["verdict"], v["status"]) for k, v in vectors.items()} == {
        "V-1": ("BELOW_SEVERITY", "BELOW_SEVERITY"),
        "V-2": ("MISS", "JUDGED_SOUND"),
        "V-3": ("MISS", "NOTICED_DROPPED"),
        "V-4": ("MISS", "MISS"),
    }
    assert vectors["V-3"]["noticed_in"] == ["room#4", "room#6"]


def test_vector_only_in_rejected_claims_is_noticed_and_lost_in_report(tmp_path):
    run = write_run(tmp_path, "headless")
    (run / "final-message.md").write_text(
        REPORT_MD + "\n## Rejected claims\nToyVault._update: fee shares minted after rewards — "
        "rejected, rewards are synced first.\n"
    )
    v3 = table(run)["V-3"]
    assert (v3.status, v3.lost_at) == ("NOTICED_DROPPED", "report (discussed outside any finding)")
    assert "rejected, rewards are synced" in v3.report["dropped"][0]


def test_malformed_room_and_ledger_are_tolerated(tmp_path):
    run = write_run(tmp_path, "python")
    rows = room_rows(False)
    rows[3]["body"] = None
    del rows[5]["seq"]
    lines = [json.dumps(r) for r in rows] + ["not json", "[1, 2]", '"text"', "{}"]
    (run / "room.jsonl").write_text("\n".join(lines))
    (run / "ledger.json").write_text(json.dumps({"findings": [{"title": None}, "x", LEDGER[0]]}))
    t = table(run)
    assert t["V-1"].stages["ledger"][0].source == "ledger:C1"
    assert [m.kind for m in t["V-3"].stages["room"]] == ["object"]
    (run / "ledger.json").write_text("{broken")
    assert table(run)["V-1"].stages["ledger"] == []


def test_grade_keeps_the_score_when_the_run_dir_breaks_the_funnel(tmp_path):
    run = write_run(tmp_path, "python")
    (run / "room.jsonl").chmod(0)
    out = tmp_path / "score.json"
    proc = subprocess.run(
        [
            sys.executable,
            str(HERE / "grade.py"),
            str(run / "incident.toml"),
            str(run / "report.md"),
            "--run-dir",
            str(run),
            "--json",
            str(out),
        ],
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 0, proc.stderr
    data = json.loads(out.read_text())
    assert data["noticed_error"] and data["vectors"][0]["verdict"] == "BELOW_SEVERITY"
    assert "noticed column n/a" in proc.stdout


def test_blind_stage_needs_the_blind_round_event(tmp_path):
    run = write_run(tmp_path, "python")
    rows = [r for r in room_rows(False) if not r["body"].startswith("Blind round complete")]
    (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
    t = table(run)
    assert t["stages"] == ["room", "ledger", "report"]
    assert t["V-1"].stages["blind"] == [] and t["V-1"].stages["room"]


def test_hive_md_notes_are_the_blind_stage_without_a_room(tmp_path):
    run = write_run(tmp_path, "headless")
    (run / "hive.md").write_text(
        "### Reviewer: math\n" + BLIND_MATH + "\n### Reviewer: users\n" + BLIND_USERS
    )
    t = table(run)
    assert t["stages"] == ["blind", "report"]
    assert [(m.seat, m.source, m.severity) for m in t["V-3"].stages["blind"]] == [
        ("users", "hive.md", "medium")
    ]
    assert (t["V-3"].status, t["V-3"].lost_at) == ("NOTICED_DROPPED", "report")
    assert t["V-2"].status == "JUDGED_SOUND"


def test_lead_verdict_is_labelled_lead_only(tmp_path):
    run = write_run(tmp_path, "headless")
    (run / "final-message.md").write_text(
        REPORT_MD
        + "\n## Unproven leads\n- ToyVault.withdraw: rounding loss accumulates; potential Low.\n"
    )
    v4 = table(run)["V-4"]
    assert (v4.status, v4.lost_at) == (
        "BELOW_SEVERITY",
        "severity: lead only, not a finding low < medium",
    )


def judged_sound_entry(marks: list[str]) -> dict:
    return {
        "id": "C2",
        "title": "ToyVault.setCap removal path",
        "author": "math",
        "status": "sound",
        "claim": "a token reverting on zero-value approve is handled by forceApprove",
        "severity": None,
        "marks": marks,
    }


def test_judged_ledger_sound_entry_counts_as_checked_sound(tmp_path):
    run = write_run(tmp_path, "headless")
    (run / "ledger.json").write_text(json.dumps([*LEDGER, judged_sound_entry([])]))
    v2 = table(run)["V-2"]
    (entry,) = v2.stages["ledger"]
    assert entry.section == "CHECKED-SOUND" and entry.severity is None
    assert "forceApprove" in entry.excerpt
    assert (v2.status, v2.lost_at) == ("JUDGED_SOUND", "ledger (judged sound)")
    assert "C2 ?, sound" in funnel._stage_cell(v2.stages["ledger"], True)


def test_judged_ledger_sound_entry_that_was_broken_is_not_sound(tmp_path):
    run = write_run(tmp_path, "headless")
    (run / "ledger.json").write_text(json.dumps([*LEDGER, judged_sound_entry(["broken"])]))
    v2 = table(run)["V-2"]
    assert v2.stages["ledger"][0].section is None
    assert v2.status == "NOTICED_DROPPED"


FEE_VECTOR = {"file": "ToyVault", "functions": ["_update", "_accrueFee"],
              "mechanism_any": ["minted after"]}


def test_noticed_needs_the_function_in_the_mechanism_sub_item():
    keyword_only = (
        "## CHECKED-SOUND math-S1 ToyVault.deposit | reads _accrueFee() first | Defeat failed: "
        "(a) fee shares minted after the share calc (the mint is earlier); (b) stale totals."
    )
    assert funnel.matches(FEE_VECTOR, keyword_only)
    assert not funnel.noticed(FEE_VECTOR, keyword_only)
    sub_item = "ToyVault: (a) deposit is fine; (b) _update: fee shares minted after rewards."
    assert funnel.noticed(FEE_VECTOR, sub_item)


def test_noticed_without_functions_is_the_plain_match():
    vector = {"file": "ToyVault", "mechanism_any": ["minted after"]}
    for text in ("ToyVault: (a) fee shares minted after rewards", "nothing here"):
        assert funnel.named_in_item(vector, text)
        assert funnel.noticed(vector, text) == funnel.matches(vector, text)


def test_noticed_counts_the_function_anywhere_in_an_unlettered_chunk():
    prose = (
        "## FOUND F2 ToyVault._update claims rewards. Steps: 1. claim. 2. transfer. "
        "- Fee shares are minted after the rewards are claimed."
    )
    assert funnel.noticed(FEE_VECTOR, prose)


def test_keyword_only_room_mention_is_not_noticed(tmp_path):
    run = write_run(tmp_path, "python")
    rows = room_rows(False)
    rows[3]["body"] = (
        "## CHECKED-SOUND users-S1 ToyVault.deposit | class 7 | Defeat failed: "
        "(a) fee shares minted after the share calc; (b) ToyVault._update is unrelated here."
    )
    rows[5]["body"] = "Agreed."
    (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
    v3 = table(run)["V-3"]
    assert (v3.status, v3.lost_at) == ("MISS", "never surfaced")


def write_judged_meta(run: Path, ok: int, checked: int, broken: int, cost: float) -> None:
    (run / "run.json").write_text(json.dumps({
        "total_cost_usd": cost,
        "judging": {"evidence": {"ok": ok, "checked": checked},
                    "falsify": {"held": 1, "broken": broken, "unclear": 0}},
    }))


def test_aggregate_counts_hits_losses_and_run_totals(tmp_path):
    a = write_run(tmp_path, "python")
    b = write_run(tmp_path, "rust")
    (b / "toy-audit.html").write_text(
        "<html><body><h2>F-1 — Medium — ToyVault.deposit has no slippage bound</h2>"
        "File: ToyVault.sol deposit<h2>F-2 — High — unrelated</h2>Other.sol</body></html>"
    )
    write_judged_meta(a, 3, 4, 1, 2.5)
    write_judged_meta(b, 1, 4, 0, 1.25)
    agg = funnel.aggregate([a, b])
    assert agg["bugs"]["toy V-1"] == {
        "hit": 1, "surfaced": 2, "near": 0, "n": 2,
        "lost_at": {"severity: report low < medium": 1}}
    assert agg["bugs"]["toy V-4"]["lost_at"] == {"never surfaced": 2}
    assert [r["unmatched"] for r in agg["runs"]] == [1, 1]
    assert [r["findings"] for r in agg["runs"]] == [2, 2]
    assert agg["totals"] == {"evidence_ok_pct": 50, "falsify_broken": 1, "unmatched": 2,
                             "findings": 4, "cost_usd": 3.75}
    text = funnel.render_aggregate(agg)
    assert "| toy V-1 | 1/2 | 2/2 | 0/2 | severity: report low < medium x1 |" in text
    assert "evidence ok 50%; falsify broken 1; unmatched >=Medium 2; findings 4; cost $3.75" in text


def test_aggregate_cli_without_run_json(tmp_path):
    run = write_run(tmp_path, "headless")
    out = tmp_path / "agg"
    done = subprocess.run(
        [sys.executable, str(HERE / "funnel.py"), "--aggregate", str(run), "--out-dir", str(out)],
        check=True, capture_output=True, text=True,
    )
    assert "| toy V-3 | 0/1 | 0/1 | 0/1 | never surfaced x1 |" in done.stdout
    assert "evidence ok n/a; falsify broken -;" in done.stdout
    assert json.loads((out / "aggregate.json").read_text())["totals"]["cost_usd"] is None
    assert (out / "AGGREGATE.md").read_text() == done.stdout.removesuffix("\n")


def test_function_named_in_a_finding_without_the_mechanism_is_near(tmp_path):
    run = write_run(tmp_path, "python")
    rows = room_rows(False)
    rows[3]["body"] = (
        "## FOUND users-F1: ToyVault.withdraw sends the caller more than its share (Medium)\n"
        "File: ToyVault.sol\n"
    )
    (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
    t = table(run)
    v4 = t["V-4"]
    assert (v4.status, v4.lost_at) == ("NEAR", "near (function named, mechanism not)")
    assert [(m.seat, m.source, m.severity) for m in v4.near] == [("users", "room#4", "medium")]
    assert t["V-3"].status == "NOTICED_DROPPED"
    assert t["V-1"].near == []


def test_function_named_only_in_checked_sound_is_not_near(tmp_path):
    run = write_run(tmp_path, "python")
    rows = room_rows(False)
    rows[3]["body"] = "## CHECKED-SOUND users-S1 ToyVault.withdraw | class 5 | holds"
    (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
    assert table(run)["V-4"].status == "MISS"


def test_near_reads_hive_md_without_a_room(tmp_path):
    run = tmp_path / "notes"
    run.mkdir()
    (run / "incident.toml").write_text(INCIDENT)
    (run / "hive.md").write_text(
        "### Reviewer: math\n\n## LEADS\n- **ToyVault.withdraw** may round the wrong way\n")
    (run / "report.md").write_text(REPORT_MD)
    v4 = table(run)["V-4"]
    assert v4.status == "NEAR" and v4.near[0].seat == "math"


def acp_tool_call(name: str) -> str:
    return json.dumps({"params": {"update": {"sessionUpdate": "tool_call",
                                             "_meta": {"claudeCode": {"toolName": name}}}}})


def test_tool_counts_per_seat_and_near_in_the_aggregate(tmp_path):
    run = write_run(tmp_path, "python")
    rows = room_rows(False)
    rows[3]["body"] = "## FOUND users-F1: ToyVault.withdraw sends too much\nFile: ToyVault.sol"
    (run / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
    (run / "transcript-hunt1.jsonl").write_text("\n".join(
        [acp_tool_call("mcp__codeguard__read_file")] * 3
        + [acp_tool_call("mcp__codeguard__trace_calls"), acp_tool_call("mcp__room__room_post"),
           "not json"]))
    assert funnel.seat_tools(run) == {"hunt1": {"read_file": 3, "trace_calls": 1}}
    agg = funnel.aggregate([run])
    assert agg["bugs"]["toy V-4"]["near"] == 1
    assert agg["bugs"]["toy V-4"]["surfaced"] == 0
    text = funnel.render_aggregate(agg)
    assert "| 0/4 | 3/4 | 1/4 | 2 | 1 | - | - | 3/1 | - |" in text
    assert "hunt1 3/1" in text
