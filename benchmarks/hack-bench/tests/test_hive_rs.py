"""hive_rs.py + hive_pack: the Rust-harness playbook, its guards and run mapping, no agents."""

from __future__ import annotations

import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import time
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
MORPHO = HERE / "incidents" / "morpho-bpa-2026.toml"


def incident(name: str = "morpho-bpa-2026") -> dict:
    return next(i for i in run.all_incidents() if i["id"] == name)


def sentinel_vars(flags=()) -> dict:
    values = hive_rs.run_vars(incident(), "http://127.0.0.1:1/mcp", SENTINEL_BEARER, set(flags))
    values["refute"] = "REFUTE-SENTINEL"
    values["facet"] = {f: f"FACET-{f}-SENTINEL" for f in FACET_IDS}
    return values


def var_file(tmp_path: Path, flags=()) -> Path:
    path = tmp_path / f"vars-{'-'.join(flags) or 'base'}.json"
    hive_rs.write_private(path, json.dumps(sentinel_vars(flags)))
    return path


def hive() -> str:
    path = hive_rs.hive_bin()
    if not path.exists() or hive_rs.hive_version(path) is None:
        pytest.skip(f"no hive binary with --var-file at {path}: build hive-cli from the harness "
                    "with var files (feat/serve-mcp) and set HIVE_HARNESS or HIVE_BIN")
    return str(path)


def errors_and_warnings(stderr: str) -> tuple[list[str], list[str]]:
    lines = stderr.splitlines()
    return ([ln for ln in lines if ln.startswith("error")],
            [ln for ln in lines if ln.startswith("warning")])


# ---- playbook -------------------------------------------------------------


@pytest.mark.parametrize("flags", [(), ("skeptic",), ("coverage",), ("skeptic", "coverage")])
def test_playbook_validates_with_real_hive(tmp_path, flags):
    done = subprocess.run([hive(), "validate", str(hive_rs.PLAYBOOK), "--var-file",
                           str(var_file(tmp_path, flags))], capture_output=True, text=True, check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors and not warnings, done.stderr
    seats = 8 if "skeptic" in flags else 7
    assert f"({seats} seats, 6 phases)" in done.stdout


def dry_run(tmp_path: Path, flags=()) -> str:
    done = subprocess.run([hive(), "dry-run", str(hive_rs.PLAYBOOK), "--var-file",
                           str(var_file(tmp_path, flags)), "--brief", hive_rs.brief_text(incident())],
                          capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr
    return done.stdout


def template_vars() -> set[str]:
    prompts = tomllib.loads(hive_rs.PLAYBOOK.read_text())["prompts"]
    return {m.group(1).split(".")[0] for body in prompts.values()
            for m in re.finditer(r"\{([A-Za-z_][\w$.-]*)(?:\|[^}\n]*)?\}", body)}


def enabled(when: str | None, flags) -> bool:
    return not when or (when.lstrip("!") in flags) != when.startswith("!")


@pytest.mark.parametrize("flags", [(), ("skeptic", "coverage")])
def test_dry_run_renders_every_seat_and_phase(tmp_path, flags):
    out = dry_run(tmp_path, flags).split("\nseats:\n", 1)[1]
    book = tomllib.loads(hive_rs.PLAYBOOK.read_text())
    for seat in book["seats"]:
        if enabled(seat.get("when"), flags):
            assert re.search(rf"^  {seat['name']} role={seat['role']} .* card=system:", out,
                             re.MULTILINE), seat["name"]
    phases = [p for p in book["phases"] if enabled(p.get("when"), flags)]
    assert len(phases) == 6
    for i, phase in enumerate(phases, 1):
        assert f'[{i}] {phase["kind"]} "{phase["id"]}"' in out
    for facet in FACET_IDS:
        assert out.count(f"FACET-{facet}-SENTINEL") == 1
    assert "REFUTE-SENTINEL" in out
    for name in template_vars() - RUNTIME_VARS:
        assert f"<{name}" not in out, name
    assert SENTINEL_BEARER not in out
    assert out.count(hive_rs.NULL_META) == (8 if "skeptic" in flags else 7)
    if "skeptic" in flags:
        assert re.search(r'^  -- skeptic: "skeptic" --', out, re.MULTILINE)
        assert "speakers=ordering,integrations,math,users,skeptic,prover" in out
        assert "reveal=manual" in out


def test_cross_review_names_reviewers_only(tmp_path):
    out = dry_run(tmp_path, ("skeptic",))
    cross = out.split('round "cross"', 1)[1].split('discuss "discuss"', 1)[0]
    for facet in FACET_IDS:
        block = cross.split(f'-- {facet}: "cross" --', 1)[1]
        peers = re.search(r"reviewer's notes \(([^)]*)\)", block).group(1).split(", ")
        assert sorted(peers) == sorted(f for f in FACET_IDS if f != facet)


def test_bridge_is_templated_and_host_has_none():
    book = tomllib.loads(hive_rs.PLAYBOOK.read_text())
    bridge = {"type": "http", "name": "codeguard", "url": "{bridge_url}",
              "headers": [{"name": "Authorization", "value": "Bearer {bridge_bearer}"}]}
    for role in ("lead", "reviewer", "prover", "skeptic"):
        assert book["roles"][role]["mcp"] == [bridge]
    assert "mcp" not in book["roles"]["host"] and "mcp" not in book["defaults"]
    assert all("mcp" not in s for s in book["seats"])


def test_run_vars_hold_tables_flags_and_bridge():
    values = hive_rs.run_vars(incident(), "http://x/mcp", "tok", {"skeptic"})
    assert values["bridge_url"] == "http://x/mcp" and values["bridge_bearer"] == "tok"
    assert values["skeptic"] == "on" and values["coverage"] == "off"
    assert set(values["facet"]) == set(FACET_IDS) == set(values["peers"])
    math = next(f for f in run.facets() if f["id"] == "math")
    assert values["facet"]["math"] == run.facet_text(incident(), math)
    assert values["refute"] == run.refute_text(incident(), hive_rs.ROOM_NOTES)
    assert all("skeptic" not in p for p in values["peers"].values())


def test_seat_meta_matches_python_locked_sessions():
    book = tomllib.loads(hive_rs.PLAYBOOK.read_text())
    options = book["defaults"]["meta"]["claudeCode"]["options"]
    assert options["tools"] == [] and options["settingSources"] == []
    assert options["extraArgs"] == {"strict-mcp-config": "@null"}
    denied = [f"mcp__codeguard__{t}" for t in run.FACET_DENIED]
    for role in ("reviewer", "skeptic"):
        assert book["roles"][role]["meta"]["claudeCode"]["options"]["disallowedTools"] == denied
    prover = book["roles"]["prover"]["meta"]["claudeCode"]["options"]["disallowedTools"]
    assert prover == ["mcp__codeguard__generate_report"]


REWORDED = {"reviewer-math.md"}


def test_reviewer_cards_join_like_the_python_bench():
    book = tomllib.loads(hive_rs.PLAYBOOK.read_text())
    seats = {s["name"]: s for s in book["seats"]}
    for facet in FACET_IDS:
        assert seats[facet]["card_files"] == ["cards/reviewer.md", f"cards/reviewer-{facet}.md"]
    referenced = [rel for s in seats.values() for rel in s.get("card_files", [])]
    referenced += [r["card_file"] for r in book["roles"].values() if "card_file" in r]
    for rel in referenced:
        assert (hive_rs.PACK / rel).is_file(), rel
    cards = hive_rs.PACK / "cards"
    for path in cards.glob("*.md"):
        if path.name != "README.md":
            assert "<!--" in path.read_text(), f"{path.name} lost its attribution"
    assert "Adapted from" not in hive_rs.cards_text()
    upstream = Path.home() / "Work" / "hive-harness" / "hive" / "cards"
    if not upstream.is_dir():
        pytest.skip(f"no Python prototype at {upstream} to compare cards with")
    for src in upstream.glob("*.md"):
        if src.name not in REWORDED:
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


# ---- leak guards ----------------------------------------------------------


def playbook_and_brief(inc: dict) -> str:
    return hive_rs.PLAYBOOK.read_text() + "\n" + hive_rs.brief_text(inc)


def test_playbook_and_brief_repeat_no_held_out_grader_phrase():
    incidents = run.all_incidents()
    assert [i["id"] for i in incidents if i.get("held_out")] == ["resupply-2025-prehack"]
    assert run.held_out_leaks(incidents) == []
    for inc in incidents:
        assert hive_rs.held_out_leaks(incidents, playbook_and_brief(inc), "playbook") == []


def test_held_out_leak_in_playbook_is_caught():
    held = incident("resupply-2025-prehack")
    phrase = held["vectors"][0]["mechanism_any"][0]
    text = playbook_and_brief(held) + f"\nplanted: {phrase}\n"
    assert hive_rs.held_out_leaks([held], text, "playbook")
    assert hive_rs.held_out_leaks([{**held, "held_out": False}], text, "playbook") == []


def test_playbook_and_brief_name_no_graded_code_for_any_incident():
    for inc in run.all_incidents():
        assert hive_rs.giveaways(inc, playbook_and_brief(inc)) == [], inc["id"]


def test_cards_are_clean_for_every_incident():
    incidents = run.all_incidents()
    assert hive_rs.held_out_leaks(incidents, hive_rs.cards_text(), "cards") == []
    for inc in incidents:
        assert hive_rs.giveaways(inc, hive_rs.cards_text(), hive_rs.card_allowlist(incidents)) == []


def test_standard_names_pass_in_cards_only_and_held_out_phrases_never():
    silo, held = incident("silo-vaults-2025"), incident("resupply-2025-prehack")
    allow = hive_rs.card_allowlist(run.all_incidents())
    card = hive_rs.cards_text() + "\nCheck deposit and withdraw at the edges.\n"
    assert hive_rs.giveaways(silo, card, allow) == []
    brief = playbook_and_brief(silo) + "\nCheck deposit and withdraw at the edges.\n"
    assert hive_rs.giveaways(silo, brief) == ["deposit", "withdraw"]
    assert hive_rs.giveaways(silo, card + "SiloVault\n", allow) == ["SiloVault"]
    phrase = held["vectors"][0]["mechanism_any"][0]
    assert hive_rs.held_out_leaks([held], card + f"\n{phrase}\n", "cards")


def test_card_allowlist_never_covers_held_out_graded_names():
    held = incident("resupply-2025-prehack")
    allow = hive_rs.card_allowlist(run.all_incidents())
    assert "convertToAssets" not in allow and "deposit" in allow
    card = hive_rs.cards_text() + "\nCompare convertToAssets with the inverse.\n"
    assert hive_rs.giveaways(held, card, allow) == ["convertToAssets"]


def checks_by_name(inc: dict, harness: dict, rendered: str, secrets=()) -> dict[str, bool]:
    return {n: ok for n, ok, _ in hive_rs.pack_checks(inc, harness, rendered, list(secrets))}


NO_PIN = {"bin": "/bin/sh", "pinned": None}


@pytest.mark.parametrize("name", ["silo-vaults-2025", "morpho-bpa-2026", "resupply-2025-prehack"])
def test_rendered_prompts_and_cards_are_clean(tmp_path, name):
    hive()
    inc = incident(name)
    path = tmp_path / "vars.json"
    hive_rs.write_private(path, json.dumps(
        hive_rs.run_vars(inc, "http://127.0.0.1:1/mcp", SENTINEL_BEARER, {"skeptic", "coverage"})))
    code, out = hive_rs.dry_run_text(path, hive_rs.brief_text(inc))
    assert code == 0, out
    checks = checks_by_name(inc, NO_PIN, out, [SENTINEL_BEARER])
    assert all(checks.values()), checks


def test_rendered_scan_catches_a_planted_phrase_and_a_missing_null():
    held = incident("resupply-2025-prehack")
    phrase = held["vectors"][0]["mechanism_any"][0]
    rendered = f"{hive_rs.NULL_META}\nfacet text with {phrase}\n"
    checks = checks_by_name(held, NO_PIN, rendered)
    assert checks["rendered prompts repeat no held-out grader phrase"] is False
    assert checks["seats get strict-mcp-config as JSON null"] is True
    checks = checks_by_name(held, NO_PIN, '{"strict-mcp-config":"@null"} getPrices')
    assert checks["seats get strict-mcp-config as JSON null"] is False
    assert checks["rendered prompts name no graded file/function/marker"] is False


def test_card_allowlisted_name_in_rendered_prompts_still_fails():
    silo = incident("silo-vaults-2025")
    checks = checks_by_name(silo, NO_PIN, hive_rs.NULL_META + "\nthen withdraw it all\n")
    assert checks["rendered prompts name no graded file/function/marker"] is False


def test_secret_values_are_redacted_before_the_scan():
    held = incident("resupply-2025-prehack")
    phrase = held["vectors"][0]["mechanism_any"][0]
    checks = checks_by_name(held, NO_PIN, hive_rs.NULL_META + f"\nBearer x{phrase}x\n",
                            [f"x{phrase}x"])
    assert checks["rendered prompts repeat no held-out grader phrase"] is True


# ---- harness pin ----------------------------------------------------------


def fake_harness(tmp_path: Path) -> tuple[Path, str]:
    repo = tmp_path / "harness"
    repo.mkdir()
    git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t"]
    subprocess.run([*git, "init", "-q"], check=True)
    (repo / "f").write_text("x")
    subprocess.run([*git, "add", "f"], check=True)
    subprocess.run([*git, "commit", "-qm", "c"], check=True)
    sha = subprocess.run([*git, "rev-parse", "HEAD"], capture_output=True, text=True,
                         check=True).stdout.strip()
    return repo, sha


def version_bin(tmp_path: Path, line: str, name: str = "hive-version") -> Path:
    path = tmp_path / name
    path.write_text(f"#!/bin/sh\necho '{line}'\n")
    path.chmod(0o755)
    return path


def test_pin_requires_the_binary_built_clean_from_the_full_commit(tmp_path):
    repo, sha = fake_harness(tmp_path)
    good = hive_rs.harness_info(repo, version_bin(tmp_path, f"hive 0.1.0 ({sha})"))
    assert good["built_rev"] == sha and good["built_dirty"] is False and good["rev"] == sha
    for pin, ok in [(sha, True), (sha[:7], True), (sha[:6], False), ("HEAD", False),
                    ("0" * 40, False), ("", False)]:
        assert hive_rs.pin_check({**good, "pinned": pin})[0] is ok, pin
    assert hive_rs.pin_check({**good, "pinned": sha, "built_dirty": True})[0] is False
    assert hive_rs.pin_check({**good, "pinned": sha, "built_rev": "1" * 40})[0] is False
    dirty = hive_rs.harness_info(repo, version_bin(tmp_path, f"hive 0.1.0 ({sha}-dirty)", "d"))
    assert dirty["built_dirty"] is True and hive_rs.pin_check({**dirty, "pinned": sha})[0] is False
    bare = hive_rs.harness_info(repo, version_bin(tmp_path, "hive 0.1.0", "bare"))
    assert bare["built_rev"] is None and hive_rs.pin_check({**bare, "pinned": sha})[0] is False


def test_pin_check_joins_preflight(tmp_path):
    repo, sha = fake_harness(tmp_path)
    info = hive_rs.harness_info(repo, version_bin(tmp_path, f"hive 0.1.0 ({'2' * 40})"))
    checks = checks_by_name(incident(), {**info, "pinned": sha[:8]}, hive_rs.NULL_META)
    assert checks["hive binary built clean from HIVE_REV"] is False
    assert "hive binary built clean from HIVE_REV" not in checks_by_name(incident(), info, "")


def test_version_of_the_harness_binary_parses():
    built = hive_rs.hive_version(Path(hive()))
    assert re.fullmatch(r"[0-9a-f]{40}", built[0])


# ---- small pieces ---------------------------------------------------------


def test_private_file_is_owner_only_and_never_reused(tmp_path):
    path = tmp_path / "vars.json"
    hive_rs.write_private(path, "x")
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    with pytest.raises(FileExistsError):
        hive_rs.write_private(path, "y")


def test_scrubbed_env_drops_every_credential():
    env = {"PATH": "/bin", "HOME": "/h", "AUDIT_MCP_BEARER": "a", "PRECEDENT_SERVICE_SECRET": "b",
           "ANTHROPIC_API_KEY": "c", "GH_TOKEN": "d", "openai_api_key": "e", "BRIDGE_URL": "u"}
    assert hive_rs.scrubbed_env(env) == {"PATH": "/bin", "HOME": "/h", "BRIDGE_URL": "u"}


# ---- Rust run dir -> collect ----------------------------------------------


def fake_rust_run(hive_dir: Path, stop_reason: str = "completed") -> None:
    hive_dir.mkdir(parents=True)
    seats = {
        "lead": {"role": "lead", "model": "opus", "turns": 2, "cost_usd": 1.5, "alive": True},
        "host": {"role": "host", "model": "sonnet", "turns": 5, "cost_usd": 0.25, "alive": True},
        "math": {"role": "reviewer", "model": "sonnet", "turns": 3, "cost_usd": 0.5, "alive": True},
        "prover": {"role": "prover", "model": "opus", "turns": 1, "cost_usd": 0.75, "alive": True},
    }
    (hive_dir / "run.json").write_text(json.dumps({
        "schema": "hive.run/1", "stop_reason": stop_reason, "error": None,
        "playbook": {"name": "audit-team", "sha256": "ab" * 32},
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
    shutil.copy(MORPHO, run_dir / "incident.toml")
    meta = {"mode": "hive-rs", "target": str(target), "model": "opus",
            "harness": {"rev": "f" * 40, "pinned": None},
            "playbook": {"sha256": "cd" * 32}}
    meta = hive_rs.map_run(run_dir, meta)
    meta["exit_code"] = 0
    (run_dir / "run.json").write_text(json.dumps(meta))

    assert meta["stop_reason"] == "completed"
    assert meta["total_cost_usd"] == 3.0 and meta["num_turns"] == 11
    assert meta["duration_minutes"] == 10.0
    assert meta["harness"]["run_rev"] == "f" * 40 and meta["harness"]["rev_mismatch"] is False
    assert meta["playbook"]["run_sha256"] == "ab" * 32
    assert meta["tool_calls"] == {"mcp__codeguard__read_file": 2, "room_read": 1}
    assert meta["per_seat"]["math"]["cost_usd"] == 0.5
    assert sorted(p.name for p in run_dir.glob("transcript*.jsonl")) == [
        "transcript-lead.jsonl", "transcript-math.jsonl"]
    hive_md = (run_dir / "hive.md").read_text()
    assert "### Reviewer: math" in hive_md and "PASS test_x" not in hive_md
    assert "OBJECTION-BODY" not in hive_md
    assert (run_dir / "final-message.md").read_text() == (run_dir / "hive" / "report.md").read_text()
    assert not (run_dir / "events.jsonl").exists()

    code = run.cmd_collect(SimpleNamespace(run_dir=run_dir))
    score = json.loads((run_dir / "score.json").read_text())
    assert Path(score["report"]) == run_dir / "final-message.md"
    text = (run_dir / "SCORE.md").read_text()
    assert "final-message.md" in text
    assert "hive-rs opus" in text and "mcp__codeguard__read_file 2" in text
    assert "per-vector stage loss: FUNNEL.md" in text
    assert "stages in this run: blind -> room -> ledger -> report" in (run_dir / "FUNNEL.md").read_text()
    assert len(json.loads((run_dir / "funnel.json").read_text())["vectors"]) == 5
    assert all("status" in v for v in score["vectors"])
    assert json.loads((run_dir / "run.json").read_text())["collected_at"]
    assert code in (0, 1)


def test_rev_mismatch_is_recorded(tmp_path):
    run_dir = tmp_path / "r"
    fake_rust_run(run_dir / "hive")
    meta = hive_rs.map_run(run_dir, {"harness": {"rev": "0" * 40}})
    assert meta["harness"]["rev_mismatch"] is True


# ---- main_run with a stub hive and a stub bridge --------------------------

STUB_HIVE = """\
#!{python}
import json, os, signal, sys, time
from pathlib import Path
args = sys.argv[1:]
if args[0] == "--version":
    print("hive 0.1.0 ({sha})"); sys.exit(0)
if args[0] == "dry-run":
    print('seats:\\n  lead meta={{"claudeCode":{{"options":{{"extraArgs":{{"strict-mcp-config":null}}}}}}}}')
    sys.exit(0)
run_dir = Path(args[args.index("--run-dir") + 1])
var_file = Path(args[args.index("--var-file") + 1])
run_dir.mkdir(parents=True)
(run_dir / "seen.json").write_text(json.dumps({{
    "env": dict(os.environ), "var_mode": oct(var_file.stat().st_mode & 0o777),
    "vars": json.loads(var_file.read_text())}}))
def finish(reason, code):
    (run_dir / "run.json").write_text(json.dumps({{"stop_reason": reason,
        "seats": {{}}, "files": {{"report": "report.md"}}, "duration_secs": 1.0}}))
    (run_dir / "report.md").write_text("## H-01 x\\nSeverity: High\\n")
    sys.exit(code)
mode = os.environ.get("STUB_MODE", "complete")
if mode == "complete":
    finish("completed", 0)
if mode == "error":
    finish("error", 1)
signal.signal(signal.SIGTERM, lambda *_: finish("interrupted", 130))
(run_dir / "started").write_text("1")
while True:
    time.sleep(0.05)
"""

DRIVER = """\
import os, sys
from pathlib import Path
from types import SimpleNamespace
sys.path.insert(0, {here!r})
import hive_rs, run as hb
tmp = Path({tmp!r})
hb.RUNS = tmp / "runs"
hb.export_dest = lambda incident: tmp / "target"
hive_rs.export = lambda path: None
hb.preflight = lambda *a, **k: [("stub preflight", True, "")]
hb.print_checks = lambda checks: all(ok for _, ok, _ in checks)
hb.all_incidents = lambda: []
class Bridge:
    def terminate(self): (tmp / "bridge-terminated").write_text("1")
    def wait(self, timeout=None): return 0
    def kill(self): pass
def start_bridge(incident, target, port, log):
    (tmp / "bridge-bearer").write_text(os.environ["AUDIT_MCP_BEARER"])
    os.environ["BRIDGE_URL"] = "http://127.0.0.1:1/mcp"
    env = {{"AUDIT_MCP_BEARER": os.environ["AUDIT_MCP_BEARER"], "AUDIT_PRECEDENT_EXCLUDE": ""}}
    if os.environ.get("STUB_MODE") != "meta-fails":
        env["AUDIT_MCP_EXCLUDE"] = ""
    return Bridge(), env
hb.start_bridge = start_bridge
hb.cmd_collect = lambda args: (tmp / "collected").write_text(str(args.run_dir)) and 0
args = SimpleNamespace(incident=Path({incident!r}), port=1, skeptic=False, coverage=False,
                       dry_run=False, grade_partial={partial!r})
sys.exit(hive_rs.main_run(args))
"""


def start_driver(tmp_path: Path, mode: str, partial: bool = False) -> subprocess.Popen:
    (tmp_path / "target").mkdir(exist_ok=True)
    stub = tmp_path / "hive"
    stub.write_text(STUB_HIVE.format(python=sys.executable, sha="a" * 40))
    stub.chmod(0o755)
    driver = tmp_path / "driver.py"
    driver.write_text(DRIVER.format(here=str(HERE), tmp=str(tmp_path), incident=str(MORPHO),
                                    partial=partial))
    env = {**os.environ, "HIVE_BIN": str(stub), "STUB_MODE": mode, "HIVE_REV": "",
           "AUDIT_MCP_BEARER": "long-lived-desk-bearer", "PRECEDENT_SERVICE_SECRET": "psecret",
           "ANTHROPIC_API_KEY": "sk-test", "GH_TOKEN": "ghp-test"}
    return subprocess.Popen([sys.executable, str(driver)], env=env, cwd=tmp_path,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def the_run(tmp_path: Path) -> Path:
    return next((tmp_path / "runs" / "morpho-bpa-2026").iterdir())


def assert_cleaned(tmp_path: Path) -> Path:
    run_dir = the_run(tmp_path)
    assert not (run_dir / "vars.json").exists()
    assert (tmp_path / "bridge-terminated").exists()
    bearer = (tmp_path / "bridge-bearer").read_text()
    assert bearer != "long-lived-desk-bearer" and len(bearer) >= 40
    return run_dir


def test_completed_run_is_collected_with_a_clean_env(tmp_path):
    proc = start_driver(tmp_path, "complete")
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0, err
    run_dir = assert_cleaned(tmp_path)
    seen = json.loads((run_dir / "hive" / "seen.json").read_text())
    assert seen["var_mode"] == "0o600"
    assert seen["vars"]["bridge_bearer"] == (tmp_path / "bridge-bearer").read_text()
    for key in ("AUDIT_MCP_BEARER", "PRECEDENT_SERVICE_SECRET", "ANTHROPIC_API_KEY", "GH_TOKEN"):
        assert key not in seen["env"], key
    assert "long-lived-desk-bearer" not in json.dumps(seen["env"])
    assert seen["vars"]["bridge_bearer"] not in (run_dir / "vars.redacted.json").read_text()
    meta = json.loads((run_dir / "run.json").read_text())
    assert meta["graded"] is True and meta["stop_reason"] == "completed"
    assert meta["harness"]["built_rev"] == "a" * 40
    assert (tmp_path / "collected").exists()


def test_sigterm_cleans_up_and_the_run_is_not_graded(tmp_path):
    proc = start_driver(tmp_path, "hang")
    deadline = time.monotonic() + 30
    while not list((tmp_path / "runs").glob("*/*/hive/started")):
        assert proc.poll() is None, proc.communicate()
        assert time.monotonic() < deadline
        time.sleep(0.05)
    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 130, err
    run_dir = assert_cleaned(tmp_path)
    meta = json.loads((run_dir / "run.json").read_text())
    assert meta["stop_reason"] == "interrupted" and meta["interrupted"] == "SIGTERM"
    assert meta["graded"] is False and meta["exit_code"] == 130
    assert not (tmp_path / "collected").exists()
    assert "--grade-partial" in err


def test_error_run_is_graded_only_with_grade_partial(tmp_path):
    proc = start_driver(tmp_path, "error")
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 1 and not (tmp_path / "collected").exists(), err
    assert json.loads((assert_cleaned(tmp_path) / "run.json").read_text())["graded"] is False
    other = tmp_path / "partial"
    other.mkdir()
    proc = start_driver(other, "error", partial=True)
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0 and (other / "collected").exists(), err


def test_exception_after_the_var_file_still_cleans_up(tmp_path):
    proc = start_driver(tmp_path, "meta-fails")
    _, err = proc.communicate(timeout=60)
    assert proc.returncode != 0 and "KeyError" in err
    run_dir = the_run(tmp_path)
    assert (run_dir / "vars.redacted.json").exists()
    assert not (run_dir / "vars.json").exists() and (tmp_path / "bridge-terminated").exists()
    assert not (run_dir / "hive").exists()
