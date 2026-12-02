"""union.py: union recall, recall@k, prior runs, unmatched findings and strategy adoption, offline."""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import union

INCIDENT = """
id = "toy"
name = "Toy vault"

[[vectors]]
id = "V-1"
title = "deposit has no slippage bound"
file = "ToyVault"
functions = ["deposit"]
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
title = "rounding drains the vault"
file = "ToyVault"
functions = ["withdraw"]
mechanism_any = ["rounding loss accumulat"]
min_severity = "high"
"""

FINDINGS = {
    "V-1": "ToyVault.deposit has no slippage bound\n\nSeverity: Medium. File ToyVault.sol, "
           "function deposit: no slippage limit on minted shares.",
    "V-2": "ToyVault.setCap reverts on a zero-value approval\n\nSeverity: Medium. File "
           "ToyVault.sol, function setCap: a zero-value approval reverts for some tokens.",
    "V-3": "ToyVault.withdraw rounding loss accumulates\n\nSeverity: High. File ToyVault.sol, "
           "function withdraw: rounding loss accumulates until the vault is drained.",
}
FALSE_POSITIVE = ("Owner can pause forever\n\nSeverity: High. File Admin.sol, function pause: "
                  "the owner can pause forever.")


def toy() -> dict:
    return tomllib.loads(INCIDENT)


def fake_run(root: Path, name: str, found=(), extra=(), strategy: str | None = None,
             reply: str = "") -> Path:
    run_dir = root / name
    run_dir.mkdir(parents=True)
    bodies = [FINDINGS[v] for v in found] + list(extra)
    report = "# Toy audit\n\n" + "\n\n".join(
        f"### {body.split('Severity: ')[1][0]}-{i}: {body}" for i, body in enumerate(bodies, 1))
    (run_dir / "final-message.md").write_text(report + "\n")
    playbook = {"name": "solo", **({"strategy": strategy} if strategy else {})}
    (run_dir / "run.json").write_text(json.dumps({"playbook": playbook}))
    frames = [{"dir": "out", "method": "session/prompt", "params": {}},
              *({"dir": "in", "method": "session/update",
                 "params": {"update": {"sessionUpdate": "agent_message_chunk",
                                       "content": {"type": "text", "text": part}}}}
                for part in (reply[:5], reply[5:])),
              {"dir": "out", "method": "session/prompt", "params": {}},
              {"dir": "in", "method": "session/update",
               "params": {"update": {"sessionUpdate": "agent_message_chunk",
                                     "content": {"type": "text", "text": "THREAT MODEL ACTORS"}}}}]
    (run_dir / "transcript-solo.jsonl").write_text("\n".join(json.dumps(f) for f in frames) + "\n")
    return run_dir


def test_each_fake_report_grades_its_vectors(tmp_path):
    run = union.run_outcome(fake_run(tmp_path, "r", ["V-1", "V-2", "V-3"]), toy(), {})
    assert run["detected"] == ["V-1", "V-2", "V-3"] and run["hit"] == run["detected"]


def test_union_is_the_or_of_runs_and_recall_at_k_the_mean_over_subsets(tmp_path):
    runs = [fake_run(tmp_path, "a", ["V-1"]), fake_run(tmp_path, "b", ["V-1", "V-2"]),
            fake_run(tmp_path, "c", []), fake_run(tmp_path, "d", ["V-3"])]
    s = union.union(toy(), runs, [])
    assert s["union"]["detected"] == ["V-1", "V-2", "V-3"]
    assert s["recall_at_k"] == {"1": 1.0, "3": 2.5, "4": 3.0}


def test_newly_raised_excludes_what_any_prior_run_detected(tmp_path):
    runs = [fake_run(tmp_path, "a", ["V-1", "V-2"]), fake_run(tmp_path, "b", ["V-3"])]
    priors = [fake_run(tmp_path, "p1", ["V-1"]), fake_run(tmp_path, "p2", ["V-2"])]
    s = union.union(toy(), runs, priors)
    assert s["prior"] == {"runs": 2, "detected": ["V-1", "V-2"]}
    assert s["newly_raised"] == ["V-3"]
    assert s["ceiling"] == ["V-1", "V-2", "V-3"]


def test_unmatched_critical_high_counts_raw_and_by_unique_title(tmp_path):
    runs = [fake_run(tmp_path, "a", ["V-1"], [FALSE_POSITIVE]),
            fake_run(tmp_path, "b", [], [FALSE_POSITIVE, FALSE_POSITIVE.replace("forever", "for a day")])]
    s = union.union(toy(), runs, [])
    assert s["unmatched_ch"] == {"per_run": [1, 2], "raw": 3, "unique": 2, "mean_per_run": 1.5}


def test_adopted_reads_the_marker_in_the_audit_turn_reply_only(tmp_path):
    markers = {name: s["marker"] for name, s in union.hive_rs.strategies().items()}
    opened = fake_run(tmp_path, "a", strategy="threat", reply="## THREAT MODEL\nassets ...")
    late = fake_run(tmp_path, "b", strategy="actor", reply="## FOUND\n...")
    sweep = fake_run(tmp_path, "c", reply="## FOUND\n...")
    assert [union.run_outcome(d, toy(), markers)["adopted"] for d in (opened, late, sweep)] == [
        True, False, None]
    assert union.run_outcome(sweep, toy(), markers)["strategy"] == "sweep"


def test_held_out_incident_is_refused(tmp_path):
    held = tmp_path / "held.toml"
    held.write_text('held_out = true\n' + INCIDENT)
    with pytest.raises(SystemExit):
        union.main([str(held), str(fake_run(tmp_path, "a", ["V-1"]))])


def test_aggregate_output_names_no_vector(tmp_path, capsys):
    out = tmp_path / "u.json"
    runs = [fake_run(tmp_path, "a", ["V-1"]), fake_run(tmp_path, "b", ["V-2"])]
    incident = tmp_path / "toy.toml"
    incident.write_text(INCIDENT)
    union.main([str(incident), *map(str, runs), "--prior", str(runs[0]), "--json", str(out),
                "--aggregate"])
    printed = capsys.readouterr().out
    assert "union detected 2/3" in printed and "newly raised 1" in printed
    for text in (printed, out.read_text()):
        assert "V-1" not in text and "V-2" not in text
