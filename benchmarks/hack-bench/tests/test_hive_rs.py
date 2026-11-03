"""hive_rs.py + hive_pack: the Rust-harness playbook, rendered and mapped, no agents."""

from __future__ import annotations

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tomllib
from pathlib import Path
from types import SimpleNamespace

import pytest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import hive_rs  # noqa: E402
import run  # noqa: E402

FACET_IDS = [f["id"] for f in run.facets()]
RUNTIME_VARS = {"since", "pending", "pending_note", "instruction", "tick", "max_ticks",
                "width", "ledger", "gaps", "workspace"}
SENTINEL_BEARER = "sentinel-bearer-0000"


def sentinel_values() -> dict[str, str]:
    values = {"bridge_url": "http://127.0.0.1:1/mcp", "bridge_bearer": SENTINEL_BEARER,
              "refute": "REFUTE-SENTINEL"}
    values |= {f"facet_{f}": f"FACET-{f}-SENTINEL" for f in FACET_IDS}
    return values


def rendered(tmp_path: Path, flags=frozenset()) -> Path:
    path = tmp_path / f"audit-{'-'.join(sorted(flags)) or 'base'}.toml"
    path.write_text(hive_rs.render(sentinel_values(), set(flags)))
    return path


def hive() -> str:
    path = hive_rs.hive_bin()
    if not path.exists():
        pytest.skip(f"hive binary not found at {path}: run `cargo build -p hive-cli` in "
                    f"{hive_rs.HARNESS} or set HIVE_BIN")
    return str(path)


def errors_and_warnings(stderr: str) -> tuple[list[str], list[str]]:
    lines = stderr.splitlines()
    return ([ln for ln in lines if ln.startswith("error")],
            [ln for ln in lines if ln.startswith("warning")])


UNUSED = {"warning: prompts.coverage: not used by any phase",
          "warning: prompts.skeptic: not used by any phase"}


@pytest.mark.parametrize("flags", [(), ("skeptic",), ("coverage",), ("skeptic", "coverage")])
def test_playbook_validates_with_real_hive(tmp_path, flags):
    path = rendered(tmp_path, flags)
    done = subprocess.run([hive(), "validate", str(path)], capture_output=True, text=True, check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors, done.stderr
    expected = {w for w in UNUSED if not any(f in w for f in flags)}
    assert set(warnings) == expected


def test_committed_template_validates_as_is():
    done = subprocess.run([hive(), "validate", str(hive_rs.PLAYBOOK)], capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr


def template_vars(text: str) -> set[str]:
    prompts = tomllib.loads(text)["prompts"]
    names = set()
    for body in prompts.values():
        for m in re.finditer(r"\{([A-Za-z_][\w$.-]*)(?:\|[^}\n]*)?\}", body):
            names.add(m.group(1).split(".")[0])
    return names


@pytest.mark.parametrize("flags", [(), ("skeptic", "coverage")])
def test_dry_run_renders_every_seat_and_phase(tmp_path, flags):
    path = rendered(tmp_path, flags)
    incident = tomllib.loads((HERE / "incidents" / "morpho-bpa-2026.toml").read_text())
    done = subprocess.run([hive(), "dry-run", str(path), "--brief", hive_rs.brief_text(incident)],
                          capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr
    out = done.stdout.split("\nseats:\n", 1)[1]
    book = tomllib.loads(path.read_text())
    for seat in book["seats"]:
        assert re.search(rf"^  {seat['name']} role={seat['role']} .* card=system:inline ", out, re.MULTILINE)
    for i, phase in enumerate(book["phases"], 1):
        assert f'[{i}] {phase["kind"]} "{phase["id"]}"' in out
    for facet in FACET_IDS:
        assert out.count(f"FACET-{facet}-SENTINEL") == 1
    assert "REFUTE-SENTINEL" in out
    for name in template_vars(path.read_text()) - RUNTIME_VARS:
        assert f"<{name}>" not in out and f"<{name}|" not in out, name
    assert not hive_rs.PLACEHOLDER.search(out)
    assert SENTINEL_BEARER not in out
    if "skeptic" in flags:
        assert re.search(r'^  -- skeptic: "skeptic" --', out, re.MULTILINE)
        assert "speakers=ordering,integrations,math,users,skeptic,prover" in out
    if "coverage" in flags:
        assert "reveal=manual" in out


def test_render_fills_bridge_facets_and_refuter_outside_templates():
    values = sentinel_values()
    book = tomllib.loads(hive_rs.render(values))
    bridge = {"type": "http", "name": "codeguard", "url": values["bridge_url"],
              "headers": [{"name": "Authorization", "value": f"Bearer {SENTINEL_BEARER}"}]}
    for role in ("lead", "reviewer", "prover"):
        assert book["roles"][role]["mcp"] == [bridge]
    assert "mcp" not in book["roles"]["host"] and "mcp" not in book.get("defaults", {})
    seats = {s["name"]: s for s in book["seats"]}
    assert "mcp" not in seats["host"]
    for facet in FACET_IDS:
        assert seats[facet]["vars"]["facet"] == values[f"facet_{facet}"]
        assert seats[facet]["role"] == "reviewer"
    assert book["vars"]["refute"] == values["refute"]
    assert "{facet}" in book["prompts"]["blind"] and "{refute}" in book["prompts"]["report"]
    assert "card_file" not in json.dumps(book)
    assert all("card" in s or "card" in book["roles"][s["role"]] for s in book["seats"])
    assert "skeptic" not in seats


def test_render_escapes_values_and_refuses_unfilled():
    values = sentinel_values() | {"facet_math": 'quote " back \\ brace {name} tab\t\nnew'}
    book = tomllib.loads(hive_rs.render(values))
    assert next(s for s in book["seats"] if s["name"] == "math")["vars"]["facet"] == values["facet_math"]
    missing = dict(values)
    del missing["bridge_bearer"]
    with pytest.raises(KeyError, match="bridge_bearer"):
        hive_rs.render(missing)


def test_seat_meta_matches_python_locked_sessions():
    book = tomllib.loads(hive_rs.render(sentinel_values(), {"skeptic"}))
    options = book["defaults"]["meta"]["claudeCode"]["options"]
    assert options["tools"] == [] and options["settingSources"] == []
    assert options["extraArgs"] == {"strict-mcp-config": "@null"}
    denied = [f"mcp__codeguard__{t}" for t in run.FACET_DENIED]
    for role in ("reviewer", "skeptic"):
        assert book["roles"][role]["meta"]["claudeCode"]["options"]["disallowedTools"] == denied
    prover = book["roles"]["prover"]["meta"]["claudeCode"]["options"]["disallowedTools"]
    assert prover == ["mcp__codeguard__generate_report"]


REWORDED = {"reviewer-math.md"}


def test_reviewer_cards_are_the_python_concatenation():
    cards = hive_rs.PACK / "cards"
    for facet in FACET_IDS:
        combined = (cards / "reviewer.md").read_text() + "\n\n" + (cards / f"reviewer-{facet}.md").read_text()
        assert (cards / "seats" / f"{facet}.md").read_text() == combined
    for path in cards.glob("*.md"):
        if path.name != "README.md":
            assert "<!--" in path.read_text(), f"{path.name} lost its attribution"
    upstream = hive_rs.HARNESS / "hive" / "cards"
    if not upstream.is_dir():
        pytest.skip(f"no harness checkout at {hive_rs.HARNESS} to compare cards with")
    for src in upstream.glob("*.md"):
        if src.name in REWORDED:
            continue
        assert (cards / src.name).read_text() == src.read_text(), src.name


def committed_files() -> list[Path]:
    listed = subprocess.run(["git", "ls-files", "-co", "--exclude-standard", "hive_pack",
                             "hive_rs.py", "README.md", "tests"],
                            cwd=HERE, capture_output=True, text=True, check=True).stdout.split()
    return [HERE / p for p in listed]


def test_no_literal_bearer_or_token_in_pack():
    secrets = [os.environ.get("AUDIT_MCP_BEARER", "")]
    secrets.append(run._env_file(run.DESK_ENV).get("AUDIT_MCP_BEARER", ""))
    files = committed_files()
    assert any(p.name == "audit.toml" for p in files)
    for path in files:
        text = path.read_text(errors="replace")
        for secret in filter(None, secrets):
            assert secret not in text, f"live bearer in {path}"
        if path.parent.name != "tests":
            for m in re.finditer(r"Bearer\s+(\S+)", text):
                assert m.group(1).startswith("{bridge_bearer}"), (path, m.group(0))


def playbook_and_brief(incident: dict) -> str:
    return hive_rs.PLAYBOOK.read_text() + "\n" + hive_rs.brief_text(incident)


def test_playbook_and_brief_repeat_no_held_out_grader_phrase():
    incidents = run.all_incidents()
    assert [i["id"] for i in incidents if i.get("held_out")] == ["resupply-2025-prehack"]
    assert run.held_out_leaks(incidents) == []
    for incident in incidents:
        assert hive_rs.held_out_leaks(incidents, playbook_and_brief(incident), "playbook") == []


def test_held_out_leak_in_playbook_is_caught():
    incident = next(i for i in run.all_incidents() if i.get("held_out"))
    phrase = incident["vectors"][0]["mechanism_any"][0]
    text = playbook_and_brief(incident) + f"\nplanted: {phrase}\n"
    assert hive_rs.held_out_leaks([incident], text, "playbook")
    assert hive_rs.held_out_leaks([{**incident, "held_out": False}], text, "playbook") == []


def test_playbook_and_brief_name_no_graded_code_for_any_incident():
    for incident in run.all_incidents():
        assert hive_rs.giveaways(incident, playbook_and_brief(incident)) == [], incident["id"]


def test_cards_are_clean_for_every_incident():
    incidents = run.all_incidents()
    assert hive_rs.held_out_leaks(incidents, hive_rs.cards_text(), "cards") == []
    harness = {"bin": str(hive_rs.hive_bin()), "pinned": None}
    for incident in incidents:
        assert hive_rs.giveaways(incident, hive_rs.cards_text(), hive_rs.card_allowlist(incidents)) == []
        failed = [n for n, ok, _ in hive_rs.pack_checks(incident, harness) if not ok]
        assert not [n for n in failed if "grader phrase" in n or "graded" in n], incident["id"]


def test_standard_names_pass_in_cards_only_and_held_out_phrases_never():
    silo = next(i for i in run.all_incidents() if i["id"] == "silo-vaults-2025")
    held = next(i for i in run.all_incidents() if i.get("held_out"))
    card = hive_rs.cards_text() + "\nCheck deposit and withdraw at the edges.\n"
    assert hive_rs.giveaways(silo, card, hive_rs.STANDARD_FUNCTIONS) == []
    brief = playbook_and_brief(silo) + "\nCheck deposit and withdraw at the edges.\n"
    assert hive_rs.giveaways(silo, brief) == ["deposit", "withdraw"]
    assert hive_rs.giveaways(silo, card + "SiloVault\n", hive_rs.STANDARD_FUNCTIONS) == ["SiloVault"]
    phrase = held["vectors"][0]["mechanism_any"][0]
    assert hive_rs.held_out_leaks([held], card + f"\n{phrase}\n", "cards")


def test_cards_reach_seats_without_attribution_comments():
    book = tomllib.loads(hive_rs.render(sentinel_values()))
    cards = [s.get("card") or book["roles"][s["role"]].get("card") for s in book["seats"]]
    assert all(cards) and not any("<!--" in c for c in cards)
    assert "Adapted from" not in hive_rs.cards_text()
    bare = tomllib.loads(hive_rs.render(sentinel_values(), cards=False))
    assert "card" not in json.dumps(bare["roles"]) and all("card" not in s for s in bare["seats"])


def test_private_file_is_owner_only_and_never_reused(tmp_path):
    path = tmp_path / "playbook.rendered.toml"
    hive_rs.write_private(path, "x")
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    with pytest.raises(FileExistsError):
        hive_rs.write_private(path, "y")


def test_toggle_switches_tagged_lines_only():
    text = "a = 1  # -skeptic\n#+skeptic a = 2\n#+skeptic\n# plain comment\n"
    assert hive_rs.toggle(text) == text
    assert hive_rs.toggle(text, {"skeptic"}) == "a = 2\n\n# plain comment\n"
    with pytest.raises(ValueError):
        hive_rs.toggle(text, {"nope"})


def fake_rust_run(hive_dir: Path) -> None:
    hive_dir.mkdir(parents=True)
    seats = {
        "lead": {"role": "lead", "model": "opus", "turns": 2, "cost_usd": 1.5, "alive": True},
        "host": {"role": "host", "model": "sonnet", "turns": 5, "cost_usd": 0.25, "alive": True},
        "math": {"role": "reviewer", "model": "sonnet", "turns": 3, "cost_usd": 0.5, "alive": True},
        "prover": {"role": "prover", "model": "opus", "turns": 1, "cost_usd": 0.75, "alive": True},
    }
    (hive_dir / "run.json").write_text(json.dumps({
        "schema": "hive.run/1", "stop_reason": "completed", "error": None,
        "playbook": {"name": "hack-bench-audit", "sha256": "ab" * 32},
        "harness": {"version": "0.1.0", "git_rev": "f" * 40},
        "duration_secs": 600.0, "ended_at": "2026-11-19T00:10:00Z",
        "seats": seats, "total_cost_usd": 3.0,
        "room": {"events": 4, "interaction": {"objections": 1}},
        "files": {"room": "room.jsonl", "events": "events.jsonl", "report": "report.md"},
    }))
    rows = [
        {"seq": 1, "seat": "conductor", "kind": "brief", "body": "Audit x", "at": 0.0, "to": []},
        {"seq": 2, "seat": "math", "kind": "post", "body": "## FOUND\nrounding drift", "at": 1.0, "to": []},
        {"seq": 3, "seat": "math", "kind": "object", "body": "OBJECTION-BODY", "at": 2.0, "to": ["prover"]},
        {"seq": 4, "seat": "prover", "kind": "post", "body": "PASS test_x", "at": 3.0, "to": []},
    ]
    (hive_dir / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows) + "\n")
    (hive_dir / "events.jsonl").write_text('{"v":1,"event":"run_start"}\n')
    (hive_dir / "ledger.json").write_text("[]")
    (hive_dir / "report.md").write_text(
        "## H-01 MetaMorpho Vault rounding drift\nSeverity: High\n\nLEDGER ACCOUNTING\n")
    frame = {"dir": "in", "method": "session/update", "params": {"update": {
        "sessionUpdate": "tool_call", "title": "read_file",
        "_meta": {"claudeCode": {"toolName": "mcp__codeguard__read_file"}}}}}
    (hive_dir / "acp-math.jsonl").write_text(json.dumps(frame) + "\nnot json\n" + json.dumps(frame) + "\n")
    (hive_dir / "acp-lead.jsonl").write_text(json.dumps(
        {"dir": "in", "params": {"update": {"sessionUpdate": "tool_call", "title": "room_read"}}}) + "\n")


def test_rust_run_dir_maps_to_collect_and_grade(tmp_path):
    run_dir = tmp_path / "20261119T000000Z-hivers"
    fake_rust_run(run_dir / "hive")
    target = tmp_path / "target"
    target.mkdir()
    shutil.copy(HERE / "incidents" / "morpho-bpa-2026.toml", run_dir / "incident.toml")
    meta = {"mode": "hive-rs", "target": str(target), "model": "opus",
            "harness": {"rev": "f" * 40, "pinned": None},
            "playbook": {"sha256": "cd" * 32}}
    meta = hive_rs.map_run(run_dir, meta)
    meta["exit_code"] = 0
    (run_dir / "run.json").write_text(json.dumps(meta))

    assert meta["stop_reason"] == "completed"
    assert meta["total_cost_usd"] == 3.0 and meta["num_turns"] == 11
    assert meta["duration_minutes"] == 10.0
    assert meta["harness"]["built_rev"] == "f" * 40 and meta["harness"]["rev_mismatch"] is False
    assert meta["playbook"]["run_sha256"] == "ab" * 32
    assert meta["tool_calls"] == {"mcp__codeguard__read_file": 2, "room_read": 1}
    assert meta["per_seat"]["math"]["cost_usd"] == 0.5
    assert sorted(p.name for p in run_dir.glob("transcript*.jsonl")) == [
        "transcript-lead.jsonl", "transcript-math.jsonl"]
    hive_md = (run_dir / "hive.md").read_text()
    assert "### Reviewer: math" in hive_md and "PASS test_x" not in hive_md
    assert "OBJECTION-BODY" not in hive_md
    assert (run_dir / "final-message.md").read_text().startswith("## H-01")
    assert not (run_dir / "events.jsonl").exists()

    code = run.cmd_collect(SimpleNamespace(run_dir=run_dir))
    assert (run_dir / "SCORE.md").exists() and (run_dir / "score.json").exists()
    score = (run_dir / "SCORE.md").read_text()
    assert "hive-rs opus" in score and "mcp__codeguard__read_file 2" in score
    assert json.loads((run_dir / "run.json").read_text())["collected_at"]
    assert code in (0, 1)


def test_rev_mismatch_is_recorded(tmp_path):
    run_dir = tmp_path / "r"
    fake_rust_run(run_dir / "hive")
    meta = hive_rs.map_run(run_dir, {"harness": {"rev": "0" * 40}})
    assert meta["harness"]["rev_mismatch"] is True


def test_pinned_harness_rev_gates_preflight(monkeypatch):
    incident = tomllib.loads((HERE / "incidents" / "morpho-bpa-2026.toml").read_text())
    harness = {"rev": "a" * 40, "dirty": False, "pinned": "b" * 12, "bin": "/nonexistent/hive"}
    checks = {name: ok for name, ok, _ in hive_rs.pack_checks(incident, harness)}
    assert checks["harness checkout at HIVE_REV, clean"] is False
    assert checks["hive binary present"] is False
    harness |= {"pinned": "a" * 12}
    checks = {name: ok for name, ok, _ in hive_rs.pack_checks(incident, harness)}
    assert checks["harness checkout at HIVE_REV, clean"] is True
    harness |= {"dirty": True}
    checks = {name: ok for name, ok, _ in hive_rs.pack_checks(incident, harness)}
    assert checks["harness checkout at HIVE_REV, clean"] is False


def test_null_convention_is_required_of_the_harness(tmp_path):
    (tmp_path / "crates" / "core").mkdir(parents=True)
    src = tmp_path / "crates" / "core" / "meta.rs"
    src.write_text('fn f() { let s = "x"; }\n')
    assert hive_rs.null_supported(tmp_path) is False
    src.write_text('const NULL: &str = "@null";\n')
    assert hive_rs.null_supported(tmp_path) is True


def test_card_allowlist_never_covers_held_out_graded_names():
    incidents = run.all_incidents()
    held = next(i for i in incidents if i["id"] == "resupply-2025-prehack")
    allow = hive_rs.card_allowlist(incidents)
    assert "convertToAssets" not in allow and "deposit" in allow
    card = hive_rs.cards_text() + "\nCompare convertToAssets with the inverse.\n"
    assert hive_rs.giveaways(held, card, allow) == ["convertToAssets"]
    harness = {"bin": str(hive_rs.hive_bin()), "pinned": None}
    real = hive_rs.cards_text
    try:
        hive_rs.cards_text = lambda pack=hive_rs.PACK: card
        failed = [n for n, ok, _ in hive_rs.pack_checks(held, harness) if not ok]
    finally:
        hive_rs.cards_text = real
    assert "cards name no graded file/function/marker" in failed
