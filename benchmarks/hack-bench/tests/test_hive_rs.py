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
                "width", "ledger", "gaps", "workspace", "entries", "appeals", "rulings"}
JUDGED = hive_rs.PLAYBOOKS["judged"]
SENTINEL_BEARER = "sentinel-bearer-0000"
MORPHO = HERE / "incidents" / "morpho-bpa-2026.toml"


def incident(name: str = "morpho-bpa-2026") -> dict:
    return next(i for i in run.all_incidents() if i["id"] == name)


def sentinel_vars(flags=(), judged: bool = False) -> dict:
    values = hive_rs.run_vars(incident(), "http://127.0.0.1:1/mcp", SENTINEL_BEARER, set(flags),
                              judged)
    values["refute"] = "REFUTE-SENTINEL"
    values["facet"] = {f: f"FACET-{f}-SENTINEL" for f in FACET_IDS}
    return values


def var_file(tmp_path: Path, flags=(), judged: bool = False) -> Path:
    path = tmp_path / f"vars-{'judged-' if judged else ''}{'-'.join(flags) or 'base'}.json"
    hive_rs.write_private(path, json.dumps(sentinel_vars(flags, judged)))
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


def dry_run(tmp_path: Path, flags=(), judged: bool = False) -> str:
    playbook = JUDGED if judged else hive_rs.PLAYBOOK
    done = subprocess.run([hive(), "dry-run", str(playbook), "--var-file",
                           str(var_file(tmp_path, flags, judged)), "--brief",
                           hive_rs.brief_text(incident())],
                          capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr
    errors, warnings = errors_and_warnings(done.stderr)
    assert not errors and not warnings, done.stderr
    return done.stdout


def template_vars(playbook: Path = hive_rs.PLAYBOOK) -> set[str]:
    prompts = tomllib.loads(playbook.read_text())["prompts"]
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


REWORDED = {"reviewer-math.md", "prover.md"}
LOCAL_DOCS = {"README.md"}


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
        if src.name not in REWORDED | LOCAL_DOCS:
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
    assert "stages in this run: room -> ledger -> report" in (run_dir / "FUNNEL.md").read_text()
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
mode = os.environ.get("STUB_MODE", "complete")
if mode == "no-run-dir":
    sys.exit(1)
if args[0] == "replay":
    run_dir = Path(args[args.index("--out") + 1]) / "20261120T000000Z-audit-team"
else:
    run_dir = Path(args[args.index("--run-dir") + 1])
var_file = Path(args[args.index("--var-file") + 1])
run_dir.mkdir(parents=True)
(run_dir / "seen.json").write_text(json.dumps({{
    "env": dict(os.environ), "var_mode": oct(var_file.stat().st_mode & 0o777),
    "vars": json.loads(var_file.read_text()), "argv": args}}))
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
hb.preflight = lambda *a, **k: [("stub preflight", os.environ["STUB_MODE"] != "preflight-fails", "")]
hb.print_checks = lambda checks: all(ok for _, ok, _ in checks)
hb.all_incidents = lambda: []
class Bridge:
    def terminate(self): (tmp / "bridge-terminated").write_text("1")
    def wait(self, timeout=None): return 0
    def kill(self): pass
def start_bridge(incident, target, port, log):
    (tmp / "bridge-bearer").write_text(os.environ["AUDIT_MCP_BEARER"])
    os.environ["BRIDGE_URL"] = f"http://127.0.0.1:{{port}}/mcp"
    env = {{"AUDIT_MCP_BEARER": os.environ["AUDIT_MCP_BEARER"], "AUDIT_PRECEDENT_EXCLUDE": ""}}
    if os.environ.get("STUB_MODE") != "meta-fails":
        env["AUDIT_MCP_EXCLUDE"] = ""
    return Bridge(), env
hb.start_bridge = start_bridge
hb.cmd_collect = lambda args: (tmp / "collected").write_text(str(args.run_dir)) and 0
if {replay!r}:
    sys.exit(hive_rs.main({replay!r}))
args = SimpleNamespace(incident=Path({incident!r}), port=1, skeptic=False, coverage=False,
                       dry_run=False, grade_partial={partial!r}, judged=False, solo={solo!r},
                       falsify=False, appeal=False, judge=False, effort=None,
                       matrix={matrix!r} == "full", matrix_only={matrix!r} == "only")
sys.exit(hive_rs.main_run(args))
"""


def start_driver(tmp_path: Path, mode: str, partial: bool = False,
                 replay: list[str] | None = None, solo: bool = False,
                 matrix: str | None = None) -> subprocess.Popen:
    (tmp_path / "target").mkdir(exist_ok=True)
    stub = tmp_path / "hive"
    stub.write_text(STUB_HIVE.format(python=sys.executable, sha="a" * 40))
    stub.chmod(0o755)
    driver = tmp_path / "driver.py"
    driver.write_text(DRIVER.format(here=str(HERE), tmp=str(tmp_path), incident=str(MORPHO),
                                    partial=partial, replay=replay, solo=solo,
                                    matrix=matrix))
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
    assert seen["argv"][:2] == ["run", str(hive_rs.PLAYBOOK)]


def test_run_json_pins_codeguard_playbook_cards_and_bearer(tmp_path):
    proc = start_driver(tmp_path, "complete")
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0, err
    run_dir = the_run(tmp_path)
    meta = json.loads((run_dir / "run.json").read_text())
    head = subprocess.run(["git", "-C", str(HERE), "rev-parse", "HEAD"], capture_output=True,
                          text=True, check=True).stdout.strip()
    assert meta["codeguard"]["rev"] == head and isinstance(meta["codeguard"]["dirty"], bool)
    assert meta["playbook"]["sha256"] == hive_rs.sha256(hive_rs.PLAYBOOK.read_bytes())
    assert meta["playbook"]["cards_sha256"] == hive_rs.pack_sha256(hive_rs.PACK / "cards")
    assert meta["playbook"]["cards_sha256"] != meta["playbook"]["pack_sha256"]
    assert meta["harness"]["pinned"] is None and meta["models"] == {}
    bearer = run_dir / hive_rs.BEARER_FILE
    assert stat.S_IMODE(bearer.stat().st_mode) == 0o600
    assert stat.S_IMODE(run_dir.stat().st_mode) == 0o700
    assert bearer.read_text() == (tmp_path / "bridge-bearer").read_text()


def test_model_ids_come_from_the_acp_quota_usage(tmp_path):
    run_dir = tmp_path / "r"
    fake_rust_run(run_dir / "hive")
    usage = {"jsonrpc": "2.0", "id": 4, "result": {"_meta": {"quota": {"model_usage": [
        {"model": "claude-haiku-5-5", "token_count": {}},
        {"model": "claude-opus-5-5", "token_count": {}}]}}}}
    with (run_dir / "hive" / "acp-lead.jsonl").open("a") as f:
        f.write(json.dumps(usage) + "\n" + json.dumps({"result": "x"}) + "\n")
    meta = hive_rs.map_run(run_dir, {})
    assert meta["models"] == {"lead": ["claude-haiku-5-5", "claude-opus-5-5"], "math": []}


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


# ---- replay -----------------------------------------------------------------

PARENT_BEARER = "parent-bearer-0123456789"


def parent_run(root: Path, bearer: bool = True) -> Path:
    parent = root / "runs" / "morpho-bpa-2026" / "20261120T000000Z-hivers-judged"
    (parent / "hive").mkdir(parents=True)
    (parent / "proofs").mkdir()
    (parent / "proofs" / "ProofA.t.sol").write_text("contract ProofA {}")
    (parent / "incident.toml").write_text(MORPHO.read_text().replace(
        'id = "morpho-bpa-2026"', 'id = "morpho-bpa-2026"\n# frozen parent copy', 1))
    values = {**sentinel_vars(("falsify",), judged=True),
              "bridge_url": "http://127.0.0.1:8931/mcp", "bridge_bearer": hive_rs.REDACTED}
    (parent / "vars.redacted.json").write_text(json.dumps(values))
    (parent / "run.json").write_text(json.dumps({
        "mode": "hive-rs", "target": str(root / "target"), "incident": "morpho-bpa-2026",
        "playbook": {"name": "judged", "path": "hive_pack/audit-judged.toml",
                     "sha256": "ee" * 32}}))
    if bearer:
        hive_rs.write_private(parent / hive_rs.BEARER_FILE, PARENT_BEARER)
    return parent


def test_replay_args_parse():
    args = hive_rs.replay_parser().parse_args(["runs/x", "--from", "judge", "--playbook", "base"])
    assert (args.run_dir, args.from_phase, args.playbook) == (Path("runs/x"), "judge", "base")
    assert not args.dry_run and not args.grade_partial
    with pytest.raises(SystemExit):
        hive_rs.replay_parser().parse_args(["runs/x"])


def test_replay_playbook_defaults_to_the_parent_and_takes_names_or_paths(tmp_path):
    meta = {"playbook": {"name": "judged", "path": "hive_pack/audit-judged.toml"}}
    assert hive_rs.replay_playbook(None, meta) == (JUDGED.resolve(), "judged")
    assert hive_rs.replay_playbook("base", meta) == (hive_rs.PLAYBOOK, "base")
    other = tmp_path / "variant.toml"
    assert hive_rs.replay_playbook(str(other), meta) == (other.resolve(), "judged")


def test_replay_command_is_hive_replay_from_the_parent_hive_dir(tmp_path):
    cmd = hive_rs.replay_command(tmp_path / "p", "falsify", JUDGED, tmp_path / "v.json",
                                 tmp_path / "n" / hive_rs.REPLAY_OUT)
    assert cmd == ["replay", str(tmp_path / "p" / "hive"), "--from", "falsify", "--playbook",
                   str(JUDGED), "--var-file", str(tmp_path / "v.json"),
                   "--out", str(tmp_path / "n" / hive_rs.REPLAY_OUT)]


def test_replay_dry_run_prints_the_command_only(tmp_path, monkeypatch, capsys):
    parent = parent_run(tmp_path)
    monkeypatch.setenv("HIVE_BIN", "/opt/hive")
    monkeypatch.setattr(hive_rs, "export", lambda path: pytest.fail("dry run exported"))
    assert hive_rs.main(["replay", str(parent), "--from", "judge", "--dry-run"]) == 0
    out = capsys.readouterr().out
    assert out.startswith(f"/opt/hive replay {parent / 'hive'} --from judge --playbook ")
    assert str(JUDGED.resolve()) in out and "--out '<new run dir>/replay-out'" in out
    assert not list((tmp_path / "runs" / "morpho-bpa-2026").glob("*-replay-*"))


def test_replay_warns_when_the_playbook_changed_since_the_parent(tmp_path, monkeypatch, capsys):
    parent = parent_run(tmp_path)
    monkeypatch.setenv("HIVE_BIN", "/opt/hive")
    meta = json.loads((parent / "run.json").read_text())
    meta["playbook"]["sha256"] = hive_rs.sha256(JUDGED.read_bytes())
    (parent / "run.json").write_text(json.dumps(meta))
    assert hive_rs.main(["replay", str(parent), "--from", "judge", "--dry-run"]) == 0
    assert "warning" not in capsys.readouterr().err
    parent = parent_run(tmp_path / "changed")
    assert hive_rs.main(["replay", str(parent), "--from", "judge", "--dry-run"]) == 0
    err = capsys.readouterr().err
    assert "warning" in err and "eeeeeeeeeeee" in err
    assert hive_rs.playbook_changed(None, JUDGED) is None


def test_replay_needs_the_parent_bearer(tmp_path, monkeypatch, capsys):
    parent = parent_run(tmp_path, bearer=False)
    monkeypatch.setattr(hive_rs, "export", lambda path: pytest.fail("exported"))
    assert hive_rs.main(["replay", str(parent), "--from", "judge"]) == 1
    assert hive_rs.BEARER_FILE in capsys.readouterr().err


def test_replay_reuses_the_parent_vars_and_records_it(tmp_path):
    parent = parent_run(tmp_path)
    proc = start_driver(tmp_path, "complete", replay=["replay", str(parent), "--from", "falsify"])
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0, err
    (run_dir,) = (tmp_path / "runs" / "morpho-bpa-2026").glob("*-hivers-replay-falsify")
    assert not (run_dir / hive_rs.REPLAY_OUT).exists() and not (run_dir / "vars.json").exists()
    seen = json.loads((run_dir / "hive" / "seen.json").read_text())
    assert seen["argv"][:6] == ["replay", str(parent / "hive"), "--from", "falsify",
                                "--playbook", str(JUDGED.resolve())]
    assert seen["argv"][-2:] == ["--out", str(run_dir / hive_rs.REPLAY_OUT)]
    parent_vars = json.loads((parent / "vars.redacted.json").read_text())
    assert seen["vars"] == {**parent_vars, "bridge_bearer": PARENT_BEARER}
    assert (tmp_path / "bridge-bearer").read_text() == PARENT_BEARER
    assert (run_dir / hive_rs.BEARER_FILE).read_text() == PARENT_BEARER
    assert (tmp_path / "target" / hive_rs.PROOFS / "ProofA.t.sol").exists()
    assert (run_dir / "incident.toml").read_text() == MORPHO.read_text()
    assert stat.S_IMODE(run_dir.stat().st_mode) == 0o700
    meta = json.loads((run_dir / "run.json").read_text())
    assert (meta["parent"], meta["from"], meta["proofs"]) == (str(parent), "falsify", {"restored": 1})
    assert (meta["parent_playbook_sha256"], meta["playbook_changed"]) == ("ee" * 32, True)
    assert meta["seed_cost_usd"] == 0.0 and meta["cumulative_cost_usd"] == meta["total_cost_usd"]
    assert meta["playbook"]["name"] == "judged"
    assert meta["playbook"]["flags"] == ["falsify"]
    assert meta["graded"] is True and meta["stop_reason"] == "completed"
    assert (tmp_path / "collected").read_text() == str(run_dir)


def test_replay_refuses_a_held_out_incident(tmp_path, monkeypatch, capsys):
    parent = parent_run(tmp_path)
    held = tmp_path / "held.toml"
    held.write_text("held_out = true\n" + MORPHO.read_text())
    monkeypatch.setattr(hive_rs, "current_incident", lambda incident_id: held)
    monkeypatch.setattr(hive_rs, "export", lambda path: pytest.fail("exported"))
    assert hive_rs.main(["replay", str(parent), "--from", "judge"]) == 1
    assert "held out" in capsys.readouterr().err


def test_proofs_are_restored_only_after_the_first_proof_phase(tmp_path, capsys):
    parent = parent_run(tmp_path)
    target = tmp_path / "target"
    assert hive_rs.proof_phase(JUDGED) == hive_rs.proof_phase(hive_rs.PLAYBOOK) == "discuss"
    for phase in ("cross", "discuss"):
        got = hive_rs.restore_proofs(parent, target, JUDGED, phase)
        assert got == {"restored": 0, "skipped": f"--from {phase} is not after discuss"}
    assert not (target / hive_rs.PROOFS).exists()
    assert "not restoring" in capsys.readouterr().err
    assert hive_rs.restore_proofs(parent, target, JUDGED, "ledger") == {"restored": 1}


def test_replay_cost_is_its_own_with_the_cumulative_kept(tmp_path):
    parent = parent_run(tmp_path)
    state = parent / "hive" / "state"
    state.mkdir()
    for done, costs in ((3, (0.75, 0.5)), (4, (2.0, 1.0))):
        (state / f"0{done}-x.json").write_text(json.dumps(
            {"done": done, "seats": {"a": {"cost_usd": costs[0]}, "b": {"cost_usd": costs[1]}}}))
    seed = hive_rs.seed_cost(parent, JUDGED, "ledger")
    assert hive_rs.phase_ids(JUDGED).index("ledger") == 3 and seed == 1.25
    run_dir = tmp_path / "r"
    fake_rust_run(run_dir / "hive")
    meta = hive_rs.map_run(run_dir, {"harness": {}, "parent": str(parent), "seed_cost_usd": seed})
    assert (meta["total_cost_usd"], meta["cumulative_cost_usd"]) == (1.75, 3.0)
    fresh = hive_rs.map_run(run_dir, {"harness": {}})
    assert fresh["total_cost_usd"] == 3.0 and "cumulative_cost_usd" not in fresh


def test_failed_preflight_restores_no_proofs(tmp_path):
    parent = parent_run(tmp_path)
    proc = start_driver(tmp_path, "preflight-fails",
                        replay=["replay", str(parent), "--from", "falsify"])
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 1 and "preflight failed" in err, err
    assert not (tmp_path / "target" / hive_rs.PROOFS).exists()


def test_replay_without_its_run_dir_is_not_graded(tmp_path):
    parent = parent_run(tmp_path)
    proc = start_driver(tmp_path, "no-run-dir",
                        replay=["replay", str(parent), "--from", "falsify"])
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 1 and "left 0 run dirs" in err, err
    (run_dir,) = (tmp_path / "runs" / "morpho-bpa-2026").glob("*-hivers-replay-falsify")
    meta = json.loads((run_dir / "run.json").read_text())
    assert meta["graded"] is False and "left 0 run dirs" in meta["error"]
    assert not (run_dir / "hive").exists() and not (tmp_path / "collected").exists()


# ---- judged playbook (arm B) ----------------------------------------------

ARM_A_SHA256 = "391550b8a54dc35709e6b76ef85329bc81e216250adaf518ac7b17bbfa3e205e"
EVIDENCE_CARD = "cards/evidence.md"
SEVERITY_CARD = "cards/severity.md"
CHANGED_PROMPTS = {"blind", "coverage", "cross", "skeptic", "host", "turn", "pending", "ledger",
                   "report", "report_ledger", "fix", "prover"}
NEW_PROMPTS = {"appeal", "appeal_ruling", "falsify", "judge", "ledger_fix"}
JUDGING_KINDS = ("appeal", "falsify", "judge")
JUDGED_COMBOS = [(), ("falsify",), ("appeal",), ("judge",), JUDGING_KINDS]


def test_arm_a_playbook_is_unchanged():
    assert hive_rs.sha256(hive_rs.PLAYBOOK.read_bytes()) == ARM_A_SHA256, (
        "audit.toml is the control arm; change audit-judged.toml instead")


def test_severity_card_keeps_evidence_quotes_and_rederives_rank():
    text = " ".join((hive_rs.PACK / SEVERITY_CARD).read_text().split())
    sentences = [s for s in re.split(r"(?<=[.;:])\s", text) if "backtick" in s]
    assert sentences and all("cell" in s or "path:line" in s for s in sentences)
    assert not any("without backticks or quotes" in s for s in sentences)
    assert "quotes code in backticks after its path:line" in text
    assert "keeps its cell" not in text and "never from the author's first rank" in text


def test_judged_playbook_drifts_from_arm_a_only_where_intended():
    base = tomllib.loads(hive_rs.PLAYBOOK.read_text())
    judged = tomllib.loads(JUDGED.read_text())
    assert set(judged) - set(base) == {"rules"}
    assert judged["defaults"] == base["defaults"] and judged["brief"] == base["brief"]
    assert base["vars"].items() <= judged["vars"].items()
    assert set(judged["vars"]) - set(base["vars"]) == {*JUDGING_KINDS, "arbiter", "appeals",
                                                       "rulings"}
    assert set(judged["roles"]) - set(base["roles"]) == {"judge"}
    for name, role in base["roles"].items():
        mine = dict(judged["roles"][name])
        if "card_file" in role:
            extra = [SEVERITY_CARD] if name == "host" else [EVIDENCE_CARD, SEVERITY_CARD]
            assert mine.pop("card_files") == [role["card_file"], *extra], name
            role = {k: v for k, v in role.items() if k != "card_file"}
        assert mine == role, name
    seats = [s for s in judged["seats"] if s["name"] != "judge"]
    for mine, seat in zip(seats, base["seats"], strict=True):
        if "card_files" in seat:
            assert mine["card_files"] == [*seat["card_files"], EVIDENCE_CARD, SEVERITY_CARD]
            mine = {k: v for k, v in mine.items() if k != "card_files"}
            seat = {k: v for k, v in seat.items() if k != "card_files"}
        assert mine == seat
    assert {"name": "judge", "role": "judge", "when": "arbiter"} in judged["seats"]
    assert judged["roles"]["judge"]["card_files"] == ["cards/judge.md", EVIDENCE_CARD,
                                                      SEVERITY_CARD]
    assert set(judged["prompts"]) == set(base["prompts"]) | NEW_PROMPTS
    for name, body in base["prompts"].items():
        if name in CHANGED_PROMPTS:
            assert judged["prompts"][name] != body, f"{name} is listed as changed but is not"
        else:
            assert judged["prompts"][name] == body, f"{name} drifted from arm A"
    shared = [p for p in judged["phases"] if p["kind"] not in JUDGING_KINDS]
    extra = {"author_field": "author", "source_field": "source", "status_field": "status",
             "reject_values": ["rejected"], "restored_status": "finding", "account_room": True,
             "fix_prompt": "ledger_fix"}
    for mine, phase in zip(shared, base["phases"], strict=True):
        if phase["kind"] == "ledger":
            assert {k: mine.pop(k) for k in extra} == extra
        if phase["kind"] == "blind" and phase["when"] == "!coverage":
            assert (phase.pop("reveal"), mine.pop("reveal")) == ("auto", "manual")
        assert mine == phase
    kinds = [p["kind"] for p in judged["phases"]]
    assert kinds.index("ledger") < kinds.index("appeal") < kinds.index("falsify") \
        < kinds.index("judge") < kinds.index("report") < kinds.index("check")


@pytest.mark.parametrize("skeptic", [False, True], ids=["noskeptic", "skeptic"])
@pytest.mark.parametrize("combo", JUDGED_COMBOS, ids=lambda c: "-".join(c) or "none")
def test_judged_playbook_validates_and_dry_runs(tmp_path, combo, skeptic):
    flags = (*combo, *(("skeptic",) if skeptic else ()))
    path = var_file(tmp_path, flags, judged=True)
    done = subprocess.run([hive(), "validate", str(JUDGED), "--var-file", str(path)],
                          capture_output=True, text=True, check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors and not warnings, done.stderr
    arbiter = bool({"appeal", "judge"} & set(combo))
    seats = 7 + skeptic + arbiter
    assert f"({seats} seats, {6 + len(combo)} phases)" in done.stdout

    done = subprocess.run([hive(), "dry-run", str(JUDGED), "--var-file", str(path), "--brief",
                           hive_rs.brief_text(incident())], capture_output=True, text=True,
                          check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors and not warnings, done.stderr
    out = done.stdout
    assert ("rules: verifiers=form,quote_exists,quote_required quote_window=3 quote_max_bytes=1048576 pile_on "
            "max_objections_per_target=2 concession_needs_evidence rank_floor") in out
    seat_block = out.split("\nseats:\n", 1)[1].split("\nphases:\n", 1)[0]
    assert bool(re.search(r"^  judge role=judge ", seat_block, re.MULTILINE)) is arbiter
    assert bool(re.search(r"^  skeptic role=skeptic ", seat_block, re.MULTILINE)) is skeptic
    for facet in FACET_IDS:
        assert re.search(rf"^  {facet} role=reviewer .*\+cards/evidence\.md\+cards/severity\.md ",
                         seat_block,
                         re.MULTILINE), facet
    kinds = re.findall(r"^\[\d+\] (\w+) ", out, re.MULTILINE)
    assert kinds == ["blind", "round", "discuss", "ledger",
                     *[k for k in JUDGING_KINDS if k in combo], "report", "check"]
    for facet in FACET_IDS:
        assert out.count(f"FACET-{facet}-SENTINEL") == 1
    assert "REFUTE-SENTINEL" in out and SENTINEL_BEARER not in out
    for name in template_vars(JUDGED) - RUNTIME_VARS:
        assert f"<{name}" not in out, name
    assert out.count(hive_rs.NULL_META) == seats
    if "falsify" in combo:
        falsify = out.split('] falsify "falsify"', 1)[1].split("\n[", 1)[0]
        assert "skeptic" in falsify.splitlines()[0].split("seats=")[1] or not skeptic
        assert "on_broken=set broken_rank=Medium broken_status=finding" in falsify


def test_effort_sets_reasoning_effort_on_reviewer_seats_only(tmp_path):
    playbook = hive_rs.effort_playbook(JUDGED, "xhigh", tmp_path / "pack")
    roles = tomllib.loads(playbook.read_text())["roles"]
    base = tomllib.loads(JUDGED.read_text())["roles"]
    assert roles["reviewer"]["meta"]["claudeCode"]["options"].pop("effort") == "xhigh"
    assert roles == base
    done = subprocess.run([hive(), "dry-run", str(playbook), "--var-file",
                           str(var_file(tmp_path, (), judged=True)), "--brief",
                           hive_rs.brief_text(incident())], capture_output=True, text=True,
                          check=False)
    assert done.returncode == 0, done.stderr
    seats = done.stdout.split("\nseats:\n", 1)[1].split("\nphases:\n", 1)[0].splitlines()
    assert {ln.split()[0] for ln in seats if '"effort":"xhigh"' in ln} == set(FACET_IDS)
    with pytest.raises(SystemExit):
        hive_rs.main([str(MORPHO), "--effort", "high", "--dry-run"])


def test_judged_run_vars_derive_the_arbiter_flag():
    def flags(enabled):
        values = hive_rs.run_vars(incident(), "http://x/mcp", "tok", set(enabled), judged=True)
        return {f for f in hive_rs.playbook_flags(True) if values[f] == "on"}
    assert flags(()) == set()
    assert flags(("falsify",)) == {"falsify"}
    assert flags(("appeal",)) == {"appeal", "arbiter"}
    assert flags(("judge", "skeptic")) == {"judge", "arbiter", "skeptic"}
    base = hive_rs.run_vars(incident(), "http://x/mcp", "tok", {"skeptic"})
    assert not set(base) & {*JUDGING_KINDS, "arbiter"}


@pytest.mark.parametrize("flag", ["--falsify", "--appeal", "--judge"])
def test_judging_flags_need_judged(flag):
    done = subprocess.run([sys.executable, str(HERE / "hive_rs.py"), str(MORPHO), flag,
                           "--dry-run"], capture_output=True, text=True, check=False,
                          env={**os.environ, "HIVE_BIN": "/nonexistent/hive"})
    assert done.returncode == 2 and f"{flag} need --judged" in done.stderr


def test_judged_playbook_and_brief_are_clean_for_every_incident():
    incidents = run.all_incidents()
    for inc in incidents:
        text = JUDGED.read_text() + "\n" + hive_rs.brief_text(inc)
        assert hive_rs.held_out_leaks(incidents, text, "judged playbook") == [], inc["id"]
        assert hive_rs.giveaways(inc, text) == [], inc["id"]


def test_new_cards_are_scanned_with_the_rest():
    text = hive_rs.cards_text()
    assert "# Evidence rule" in text and "# Role card: judge" in text
    assert "# Severity rubric" in text
    assert "Own: judged arm" not in text


@pytest.mark.parametrize("name", ["silo-vaults-2025", "morpho-bpa-2026", "superrare-2025",
                                  "resupply-2025-prehack"])
def test_judged_rendered_prompts_are_clean(tmp_path, name):
    hive()
    inc = incident(name)
    path = tmp_path / "vars.json"
    hive_rs.write_private(path, json.dumps(hive_rs.run_vars(
        inc, "http://127.0.0.1:1/mcp", SENTINEL_BEARER,
        {"skeptic", "coverage", *JUDGING_KINDS}, judged=True)))
    code, out = hive_rs.dry_run_text(path, hive_rs.brief_text(inc), playbook=JUDGED)
    assert code == 0, out
    assert '] judge "judge"' in out and '] falsify "falsify"' in out
    checks = {n: ok for n, ok, _ in hive_rs.pack_checks(inc, NO_PIN, out, [SENTINEL_BEARER],
                                                         JUDGED)}
    assert all(checks.values()), checks


def test_pack_checks_scan_the_selected_playbook(tmp_path):
    silo = incident("silo-vaults-2025")
    planted = tmp_path / "planted.toml"
    planted.write_text(JUDGED.read_text() + '\n# SiloVault\n')
    checks = {n: ok for n, ok, _ in hive_rs.pack_checks(silo, NO_PIN, hive_rs.NULL_META, [],
                                                         planted)}
    assert checks["playbook and brief name no graded file/function/marker"] is False


QUOTE_MISS = ["quote_exists: src/A.sol:4: quoted text not found within 3 lines"]
NO_QUOTE = ["quote_required: no checked quote"]


def judged_room() -> list[dict]:
    return [
        {"seq": 1, "seat": "conductor", "kind": "brief", "body": "Audit x", "at": 0.0, "to": []},
        {"seq": 2, "seat": "math", "kind": "post", "body": "## FOUND\nx", "target": "math-F1",
         "rank": "High", "at": 1.0, "to": []},
        {"seq": 3, "seat": "users", "kind": "object", "body": "a", "target": "math-F1",
         "rank": "high-ish", "at": 2.0, "to": ["math"],
         "evidence": {"ok": True, "cites": ["src/A.sol:3", '"uint256 public elapsed"']}},
        {"seq": 4, "seat": "ordering", "kind": "object", "body": "b", "target": "math-F1",
         "evidence": {"ok": False, "notes": QUOTE_MISS}, "at": 3.0, "to": ["math"]},
        {"seq": 5, "seat": "ordering", "kind": "object", "body": "c", "target": "math-F1",
         "evidence": {"ok": False, "notes": ["form: no quote, file:line or room seq"]},
         "pile_on": "no new evidence", "at": 4.0, "to": ["math"]},
        {"seq": 6, "seat": "math", "kind": "answer", "body": "ok", "re": [4, 5], "concede": True,
         "concession": {"to": [4, 5], "evidenced": False}, "at": 5.0, "to": ["ordering"]},
        {"seq": 7, "seat": "math", "kind": "answer", "body": "ok", "re": [3], "concede": True,
         "concession": {"to": [3], "evidenced": True}, "at": 6.0, "to": ["users"]},
    ]


def judged_ledger() -> list[dict]:
    quoted = "src/A.sol:3 `uint256 public elapsed = 1;`"
    return [
        {"id": "C1", "title": "x", "author": "math", "status": "finding", "severity": "High",
         "marks": ["conceded_without_evidence"], "history": [
             {"event": "initial", "by": "math", "value": "High", "source": "room"},
             {"event": "objection", "by": "users", "evidence_ok": True, "pile_on": None},
             {"event": "objection", "by": "ordering", "evidence_ok": False, "notes": QUOTE_MISS},
             {"event": "restored", "by": "harness", "from": "Low", "to": "High"},
             {"event": "appeal", "by": "math", "phase": "appeal", "evidence": "src/A.sol:3 holds",
              "evidence_ok": False, "notes": NO_QUOTE},
             {"event": "ruling", "by": "judge", "phase": "appeal", "applied": True,
              "evidence": quoted, "evidence_ok": True, "notes": []},
             {"event": "ruling", "by": "judge", "phase": "judge", "applied": False,
              "evidence": "trust me", "evidence_ok": False,
              "notes": ["form: no quote, file:line or room seq"]},
             {"event": "final", "value": "High", "status": "finding"}]},
        {"id": "C2", "title": "y", "author": "users", "status": "sound", "severity": None,
         "marks": ["survived_falsification"], "history": [
             {"event": "falsify", "by": "math", "phase": "falsify", "outcome": "held",
              "evidence": "src/A.sol:4 `not in the file at all`", "evidence_ok": False,
              "notes": QUOTE_MISS},
             {"event": "falsified", "by": "harness", "phase": "falsify", "outcome": "held"}]},
        {"id": "C3", "title": "z", "author": "users", "status": "finding", "severity": "Medium",
         "marks": ["broken"], "history": [
             {"event": "falsify", "by": "math", "phase": "falsify", "outcome": "broken",
              "evidence": quoted, "evidence_ok": True, "notes": []},
             {"event": "falsified", "by": "harness", "phase": "falsify", "outcome": "broken"}]},
        {"id": "C4", "title": "w", "author": "math", "status": "sound", "severity": None,
         "marks": [], "history": [
             {"event": "falsify", "by": "users", "phase": "falsify", "outcome": "unclear",
              "evidence": "", "evidence_ok": False, "notes": []},
             {"event": "falsified", "by": "harness", "phase": "falsify", "outcome": "unclear"}]},
    ]


def judged_rust_run(hive_dir: Path) -> None:
    fake_rust_run(hive_dir)
    (hive_dir / "room.jsonl").write_text("\n".join(json.dumps(r) for r in judged_room()) + "\n")
    (hive_dir / "ledger.json").write_text(json.dumps(judged_ledger()))


def test_map_run_summarises_judging_from_ledger_history_and_room(tmp_path):
    run_dir = tmp_path / "20261119T000000Z-hivers-judged"
    judged_rust_run(run_dir / "hive")
    meta = hive_rs.map_run(run_dir, {"harness": {}, "playbook": {"name": "judged"}})
    j = meta["judging"]
    assert j["objections"] == {"total": 3, "evidence_ok": 1, "pile_on": 1}
    assert j["appeals"] == {"filed": 1, "rulings": 1, "applied": 1}
    assert j["falsify"] == {"held": 1, "broken": 1, "unclear": 1}
    assert j["evidence"] == {"checked": 9, "ok": 3, "quote_exists_failures": 2,
                             "no_checked_quote": 1, "pass_rate": 0.33}
    assert j["ranks_outside_order"] == 1 and j["rank_restored"] == 1

    target = tmp_path / "target"
    target.mkdir()
    shutil.copy(MORPHO, run_dir / "incident.toml")
    meta.update(mode="hive-rs", target=str(target), model="opus", exit_code=0)
    (run_dir / "run.json").write_text(json.dumps(meta))
    run.cmd_collect(SimpleNamespace(run_dir=run_dir))
    score = (run_dir / "SCORE.md").read_text()
    assert "\njudging: objections 3" in score
    assert "quote_exists failed 2; no checked quote 1;" in score


def test_arm_a_run_gets_no_judging_summary_even_with_history(tmp_path):
    run_dir = tmp_path / "20261119T000000Z-hivers"
    judged_rust_run(run_dir / "hive")
    for meta in ({}, {"playbook": {"name": "base"}}):
        assert "judging" not in hive_rs.map_run(run_dir, dict(meta))
    target = tmp_path / "target"
    target.mkdir()
    shutil.copy(MORPHO, run_dir / "incident.toml")
    meta = {"mode": "hive-rs", "target": str(target), "model": "opus", "exit_code": 0,
            "playbook": {"name": "base"}, "judging": {"line": "stale"}}
    (run_dir / "run.json").write_text(json.dumps(meta))
    run.cmd_collect(SimpleNamespace(run_dir=run_dir))
    assert "judging:" not in (run_dir / "SCORE.md").read_text()


ACCOUNTING_PROBE = """## F-1 High a
LEDGER ACCOUNTING
C1 -> F-1 High (unproven)
C2 -> F-2 Medium (unproven; potential High)
C3 -> REJECTED: src/A.sol:3 `uint256 public elapsed = block.timestamp - 100;`
C4 -> SOUND (survived falsification)
C5 -> REJECTED: src/A.sol:3 `this line is not in the file`
C6 -> REJECTED: src/A.sol:3
"""


def test_judged_accounting_forms_against_the_real_check(tmp_path):
    fake = Path(hive()).with_name("hive-fake-agent")
    if not fake.exists():
        pytest.skip(f"no {fake}: cargo build -p hive-fake-agent in the harness")
    judged = tomllib.loads(JUDGED.read_text())
    ledger_phase = next(p for p in judged["phases"] if p["kind"] == "ledger")
    check_phase = next(p for p in judged["phases"] if p["kind"] == "check")
    ws = tmp_path / "ws" / "src"
    ws.mkdir(parents=True)
    (ws / "A.sol").write_text("pragma solidity ^0.8.0;\ncontract A {\n"
                              "    uint256 public elapsed = block.timestamp - 100;\n}\n")
    entries = [{"id": f"C{i}", "title": f"t{i}", "author": "lead", "status": status,
                "severity": sev}
               for i, (status, sev) in enumerate([("finding", "High"), ("finding", "High"),
                                                  ("finding", "Medium"), ("sound", None),
                                                  ("finding", "Low"), ("finding", "Low")],
                                                 1)]
    rules = tmp_path / "rules.json"
    rules.write_text(json.dumps([
        {"match": "LEDGER-PROBE", "script": {"op": "echo", "text": json.dumps({"findings": entries})}},
        {"match": "FIX-PROBE", "script": {"op": "echo", "text": ACCOUNTING_PROBE}},
        {"match": "REPORT-PROBE", "script": {"op": "echo", "text": ACCOUNTING_PROBE}}]))

    def toml_value(v):
        return json.dumps(v) if not isinstance(v, bool) else str(v).lower()

    def table(d):
        return "\n".join(f"{k} = {toml_value(v)}" for k, v in d.items() if k != "prompt")

    playbook = tmp_path / "probe.toml"
    playbook.write_text(f"""schema = "hive.playbook/1"
name = "probe"
brief = "probe"
[defaults]
command = [{json.dumps(str(fake))}]
env = {{ HIVE_FAKE_SCRIPT = {json.dumps(str(rules))} }}
[rules]
{table(judged["rules"])}
[[seats]]
name = "host"
role = "host"
[[seats]]
name = "lead"
role = "lead"
[prompts]
ledger = "LEDGER-PROBE"
report = "REPORT-PROBE"
report_ledger = " {{ledger}}"
fix = "FIX-PROBE {{gaps}}"
ledger_fix = "LEDGER-FIX-PROBE {{gaps}}"
[[phases]]
{table(ledger_phase)}
prompt = "ledger"
[[phases]]
kind = "report"
id = "report"
seat = "lead"
prompt = "report"
ledger_prompt = "report_ledger"
[[phases]]
{table(check_phase)}
""")
    done = subprocess.run([hive(), "run", str(playbook), "--workspace", str(tmp_path / "ws"),
                           "--run-dir", str(tmp_path / "run")], capture_output=True, text=True,
                          check=False, timeout=120)
    assert done.returncode == 0, done.stderr
    events = [json.loads(line) for line in (tmp_path / "run" / "events.jsonl").read_text()
              .splitlines()]
    (gaps,) = [e["fields"]["gaps"] for e in events if e["event"] == "check"]
    assert sorted(g.split()[0] for g in gaps) == ["C2", "C5", "C6"], gaps


def test_facets_and_checklist_give_nothing_away():
    checklist = hive_rs.hb.CHECKLIST.read_text()
    assert len(re.findall(r"^\d+\. ", checklist, re.M)) == 28
    assert hive_rs.hb.held_out_leaks(hive_rs.hb.all_incidents()) == []
    for incident in hive_rs.hb.all_incidents():
        assert hive_rs.giveaways(incident, checklist) == []
        for facet in hive_rs.hb.facets():
            assert hive_rs.giveaways(incident, facet["focus"]) == [], facet["id"]


# ---- solo arm -------------------------------------------------------------

SOLO = hive_rs.PLAYBOOKS["solo"]
SOLO_PHASES = [("prompt", "audit"), ("prompt", "coverage"), ("prompt", "challenge"),
               ("report", "report")]


def solo_var_file(tmp_path: Path) -> Path:
    path = tmp_path / "vars-solo.json"
    values = hive_rs.solo_vars(incident(), "http://127.0.0.1:1/mcp", SENTINEL_BEARER)
    hive_rs.write_private(path, json.dumps({**values, "task": "TASK-SENTINEL"}))
    return path


def test_solo_playbook_validates_and_dry_runs(tmp_path):
    path = solo_var_file(tmp_path)
    done = subprocess.run([hive(), "validate", str(SOLO), "--var-file", str(path)],
                          capture_output=True, text=True, check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors and not warnings, done.stderr
    assert "(1 seats, 4 phases)" in done.stdout
    done = subprocess.run([hive(), "dry-run", str(SOLO), "--var-file", str(path), "--brief",
                           hive_rs.brief_text(incident(), "solo")], capture_output=True,
                          text=True, check=False)
    assert done.returncode == 0, done.stderr
    out = done.stdout
    seats = out.split("\nseats:\n", 1)[1].split("\nphases:\n", 1)[0].splitlines()
    assert [ln.split()[:2] for ln in seats if ln.strip() and "disabled" not in ln] == [
        ["solo", "role=solo"]]
    assert re.findall(r'^\[\d+\] (\w+) "(\w+)"', out, re.MULTILINE) == SOLO_PHASES
    assert out.count("TASK-SENTINEL") == 1 and SENTINEL_BEARER not in out
    empty = {k for k, v in tomllib.loads(SOLO.read_text())["vars"].items() if v == ""}
    for name in template_vars(SOLO) - RUNTIME_VARS - empty:
        assert f"<{name}" not in out, name
    assert out.count(hive_rs.NULL_META) == 1


def test_solo_vars_and_brief_carry_no_team_wording():
    values = hive_rs.solo_vars(incident(), "http://x/mcp", "tok")
    assert values["task"] == run.task_text(incident(), single=True)
    for text in (values["task"], hive_rs.brief_text(incident(), "solo")):
        assert "reviewers" not in text and "spawn_task" not in text


@pytest.mark.parametrize("flags", [["--judged"], ["--skeptic"], ["--coverage"]])
def test_solo_refuses_team_flags(flags):
    with pytest.raises(SystemExit):
        hive_rs.main([str(MORPHO), "--solo", *flags, "--dry-run"])


def test_solo_run_launches_the_solo_playbook(tmp_path):
    proc = start_driver(tmp_path, "complete", solo=True)
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0, err
    (run_dir,) = (tmp_path / "runs" / "morpho-bpa-2026").glob("*-hivers-solo")
    seen = json.loads((run_dir / "hive" / "seen.json").read_text())
    assert seen["argv"][:2] == ["run", str(SOLO)]
    assert set(seen["vars"]) == {"bridge_url", "bridge_bearer", "task"}
    meta = json.loads((run_dir / "run.json").read_text())
    assert meta["playbook"]["name"] == "solo" and meta["facet_model"] is None
    assert "judging" not in meta and meta["budget_hit"] is False


def test_solo_ranking_rules_match_the_refuter_brief():
    challenge = tomllib.loads(SOLO.read_text())["prompts"]["challenge"]
    refute = (HERE / "task-refute.md").read_text()
    for start in ("Before you rank any candidate Low", "Rank by impact and by who"):
        block = challenge[challenge.index(start):].split("\n\n")[0]
        assert block in refute, start


def test_budget_error_is_recorded(tmp_path):
    run_dir = tmp_path / "r"
    fake_rust_run(run_dir / "hive")
    error = {"id": 7, "error": {"code": -32603, "message": "error_max_budget_usd"}}
    with (run_dir / "hive" / "acp-lead.jsonl").open("a") as f:
        f.write(json.dumps(error) + "\n")
    assert hive_rs.map_run(run_dir, {})["budget_hit"] is True


@pytest.mark.parametrize("name", ["silo-vaults-2025", "morpho-bpa-2026", "superrare-2025"])
def test_solo_rendered_prompts_are_clean(tmp_path, name):
    hive()
    inc = incident(name)
    path = tmp_path / "vars.json"
    hive_rs.write_private(path, json.dumps(hive_rs.solo_vars(
        inc, "http://127.0.0.1:1/mcp", SENTINEL_BEARER)))
    code, out = hive_rs.dry_run_text(path, hive_rs.brief_text(inc, "solo"), playbook=SOLO)
    assert code == 0, out
    checks = {n: ok for n, ok, _ in hive_rs.pack_checks(inc, NO_PIN, out, [SENTINEL_BEARER],
                                                         SOLO, "solo")}
    assert all(checks.values()), checks


# ---- matrices -------------------------------------------------------------

MATRIX_PHASES = {
    "full": [("blind", "matrices"), ("prompt", "audit"), ("prompt", "coverage"),
             ("prompt", "challenge"), ("ledger", "gaps"), ("report", "report"),
             ("check", "accounting")],
    "only": [("blind", "matrices")],
}
MATRIX_SEAT_ROLES = {
    "full": [["guard", "role=matrix"], ["exit", "role=matrix"], ["actor", "role=matrix"],
             ["clerk", "role=clerk"], ["solo", "role=solo"]],
    "only": [["guard", "role=matrix"], ["exit", "role=matrix"], ["actor", "role=matrix"]],
}
INVENTORY_SENTINEL = "Vault.enter(uint256) | - | src/Vault.sol:7"


@pytest.mark.parametrize("mode", ["full", "only"])
def test_matrix_playbook_validates_and_dry_runs(tmp_path, mode):
    path = tmp_path / "vars.json"
    values = hive_rs.solo_vars(incident(), "http://127.0.0.1:1/mcp", SENTINEL_BEARER, mode,
                               INVENTORY_SENTINEL, 1)
    hive_rs.write_private(path, json.dumps(values))
    done = subprocess.run([hive(), "validate", str(SOLO), "--var-file", str(path)],
                          capture_output=True, text=True, check=False)
    errors, warnings = errors_and_warnings(done.stderr)
    assert done.returncode == 0 and not errors and not warnings, done.stderr
    done = subprocess.run([hive(), "dry-run", str(SOLO), "--var-file", str(path), "--brief",
                           hive_rs.brief_text(incident(), "solo", mode)], capture_output=True,
                          text=True, check=False)
    assert done.returncode == 0, done.stderr
    out = done.stdout
    seats = out.split("\nseats:\n", 1)[1].split("\nphases:\n", 1)[0].splitlines()
    assert [ln.split()[:2] for ln in seats if ln.strip() and "disabled" not in ln] == \
        MATRIX_SEAT_ROLES[mode]
    assert re.findall(r'^\[\d+\] (\w+) "(\w+)"', out, re.MULTILINE) == MATRIX_PHASES[mode]
    assert out.count(INVENTORY_SENTINEL) == 3
    for seat, prefix in hive_rs.MATRIX_SEATS.items():
        assert f'You are seat "{seat}"' in out and f"numbered from {prefix}-1" in out
    assert SENTINEL_BEARER not in out


def test_matrix_off_keeps_the_solo_var_file_and_prompts():
    values = hive_rs.solo_vars(incident(), "http://x/mcp", "tok")
    assert set(values) == {"bridge_url", "bridge_bearer", "task"}
    prompts = tomllib.loads(SOLO.read_text())["prompts"]
    assert prompts["audit"].endswith("NOT REACHED.{matrix_audit}")
    full = hive_rs.solo_vars(incident(), "http://x/mcp", "tok", "full", "", 0)
    only = hive_rs.solo_vars(incident(), "http://x/mcp", "tok", "only", "", 0)
    assert full["matrix_audit"] == hive_rs.MATRIX_AUDIT and only["matrix_audit"] == ""
    for name in ("audit", "coverage", "challenge", "report"):
        assert "GX" not in prompts[name] and "LEDGER ACCOUNTING" not in prompts[name]


@pytest.mark.parametrize("flags", [["--matrix"], ["--matrix-only"], ["--judged", "--matrix"],
                                   ["--solo", "--matrix", "--matrix-only"]])
def test_matrix_flags_need_solo_and_exclude_each_other(flags):
    with pytest.raises(SystemExit):
        hive_rs.main([str(MORPHO), *flags, "--dry-run"])


VAULT = """pragma solidity ^0.8.0;
contract Vault {
    address public owner;
    uint256 public limit;
    IERC20 public token;
    modifier onlyOwner() { _; }
    function enter(uint256 v) external {
        _pull(v);
    }
    function _pull(uint256 v) internal {
        token.transferFrom(msg.sender, address(this), v);
    }
    function tip() external payable {}
    function setLimit(uint256 n) external onlyOwner {
        limit = n;
    }
    function claim() external {
        require(msg.sender == owner);
        limit = 0;
    }
}
"""
SCOPE_INCIDENT = {"task": {"scope": "every contract under src/", "out_of_scope": "src/old/"},
                  "blind": {"path_exclude": ["src/secret/"]}}


def inventory_target(tmp_path: Path) -> Path:
    target = tmp_path / "target"
    for rel in ("src/Vault.sol", "src/old/Old.sol", "src/mocks/M.sol", "src/secret/S.sol",
                "other/O.sol"):
        (target / rel).parent.mkdir(parents=True, exist_ok=True)
        (target / rel).write_text(VAULT.replace("Vault", Path(rel).stem))
    return target


def test_inventory_lists_in_scope_rows_and_seeds(tmp_path):
    text, rows = hive_rs.inventory(SCOPE_INCIDENT, inventory_target(tmp_path))
    assert rows == 4
    lines = text.splitlines()
    assert lines[0].startswith("ROWS (4):")
    assert "Vault.enter(uint256) | - | src/Vault.sol:7" in lines
    assert "Vault.setLimit(uint256) | onlyOwner | src/Vault.sol:14" in lines
    assert not any(name in text for name in ("Old.", "M.", "S.", "O."))
    edges = lines[lines.index("IN-EDGE SEEDS (payable, or pulling tokens in):") + 1:
                  lines.index("ACTOR SEEDS (modifiers and caller checks):")]
    assert edges == ["Vault.enter(uint256) | src/Vault.sol:7 | calls transferFrom",
                     "Vault.tip() | src/Vault.sol:13 | payable"]
    assert lines[-2:] == ["modifier onlyOwner", "caller check `msg.sender == owner`"]
    assert hive_rs.inventory_parts(text) == {
        "guard": ["Vault.enter(uint256)", "Vault.tip()", "Vault.setLimit(uint256)",
                  "Vault.claim()"],
        "exit": ["Vault.enter(uint256)", "Vault.tip()"],
        "actor": ["onlyOwner", "msg.sender == owner"],
    }


def test_inventory_overflow_keeps_the_seeds(tmp_path, monkeypatch):
    target = inventory_target(tmp_path)
    full, _ = hive_rs.inventory(SCOPE_INCIDENT, target)
    monkeypatch.setattr(hive_rs, "INVENTORY_CHARS", len(full) - 10)
    text, rows = hive_rs.inventory(SCOPE_INCIDENT, target)
    assert rows == 4 and len(text) <= len(full) - 10
    assert hive_rs.INVENTORY_MORE in text and text.endswith("caller check `msg.sender == owner`")


def test_rendered_scan_skips_lines_read_off_the_code():
    silo = incident("silo-vaults-2025")
    graded = silo["vectors"][0]["functions"][0]
    line = f"Vault.{graded}(uint256) | - | src/Vault.sol:7"
    rendered = f"{hive_rs.NULL_META}\n    {line}\n"
    name = "rendered prompts name no graded file/function/marker"
    checks = {n: ok for n, ok, _ in hive_rs.pack_checks(silo, NO_PIN, rendered)}
    assert checks[name] is False
    checks = {n: ok for n, ok, _ in hive_rs.pack_checks(silo, NO_PIN, rendered, derived=line)}
    assert checks[name] is True


def test_matrix_wording_echo_names_ids_only():
    wording = hive_rs.matrix_wording()
    phrase = "fill one matrix, cell by cell"
    assert phrase in wording
    planted = {"id": "toy", "vectors": [{"id": "V-9", "mechanism_any": [phrase.upper(), "cell"]}]}
    assert hive_rs.phrase_echoes([planted], wording) == ["toy V-9"]
    assert hive_rs.phrase_echoes(run.all_incidents(), wording) == []
    checks = hive_rs.pack_checks(incident(), NO_PIN, hive_rs.NULL_META, playbook=SOLO, name="solo")
    (check,) = [c for c in checks if c[0].startswith("matrix wording")]
    assert check[1] is True


def test_gap_lines_are_their_own_chunks_and_never_grader_ids():
    body = ("## GAPS\n- GX-1 | src/A.sol:4 A.set | Delay | owner sets it at once\n"
            "- AX-2 | src/A.sol:9 A.run | Value taken | SEMI_TRUSTED keeper takes it\n")
    chunks = hive_rs.funnel.chunks(body)
    assert [c.split(" |")[0] for _, c in chunks[1:]] == ["- GX-1", "- AX-2"]
    assert not hive_rs.funnel.grade.FINDING_ID.search(body)


MATRIX_INVENTORY = """ROWS (3): Contract.function(signature) | modifiers | file:line
Vault.enter(uint256) | - | src/Vault.sol:7
Vault.setLimit(uint256) | onlyOwner | src/Vault.sol:14
Vault.claim() | - | src/Vault.sol:17
IN-EDGE SEEDS (payable, or pulling tokens in):
Vault.enter(uint256) | src/Vault.sol:7 | calls transferFrom
ACTOR SEEDS (modifiers and caller checks):
modifier onlyOwner
"""


def matrix_run(run_dir: Path, report: str) -> list[dict]:
    hive_dir = run_dir / "hive"
    hive_dir.mkdir(parents=True)
    (run_dir / hive_rs.INVENTORY_FILE).write_text(MATRIX_INVENTORY)
    room = [
        {"seat": "guard", "kind": "post",
         "body": "- Vault.enter(uint256) | ABSENT | ABSENT\n"
                 "- Vault.setLimit(uint256) | present | ABSENT\n"
                 "Vault.claim() is mentioned but has no row"},
        {"seat": "guard", "kind": "post",
         "body": "## GAPS\n- GX-1 | src/Vault.sol:7 Vault.enter | Caller | anyone\n"
                 "- GX-2 | src/Vault.sol:7 Vault.enter | Bounds | anyone\n"
                 "- GX-3 | src/Vault.sol:14 Vault.setLimit | Delay | owner at once"},
        {"seat": "exit", "kind": "post", "body": "- Vault.enter(uint256) | paused | ABSENT\n"
                                                 "- EX-1 | src/Vault.sol:7 Vault.enter | Paused | stuck"},
        {"seat": "actor", "kind": "post", "body": "onlyOwner | ABSENT"},
        {"seat": "solo", "kind": "post", "body": "- GX-9 | not a matrix seat | x | y"},
    ]
    ledger = [{"id": g, "title": "t", "file": "src/Vault.sol:7"}
              for g in ("GX-1", "GX-2", "GX-3", "EX-1")]
    (run_dir / "ledger.json").write_text(json.dumps(ledger))
    (run_dir / "final-message.md").write_text(report)
    (hive_dir / "events.jsonl").write_text(
        json.dumps({"event": "check", "fields": {"gaps": ["GX-3 (missing)"]}}) + "\n"
        + json.dumps({"event": "recheck", "fields": {"gaps": []}}) + "\n")
    return room


def test_matrix_summary_counts_rows_gaps_and_accounting(tmp_path):
    report = ("### H-1: x\n## Trust-model findings\n### L-1: y\nLEDGER ACCOUNTING\n"
              "GX-1 -> missing first\nGX-2 -> REJECTED src/Vault.sol:8 `require(v > 0);`\n"
              "GX-3 -> trust tier L-1\n\nLEDGER ACCOUNTING (corrected)\nGX-1 -> H-1\n")
    room = matrix_run(tmp_path, report)
    calls = {"mcp__codeguard__function_matrix": 4, "mcp__codeguard__read_file": 9}
    summary = hive_rs.matrix_summary(tmp_path, room, calls)
    assert summary["matrices"] == {
        "guard": {"rows_expected": 3, "rows_filled": 2, "absent_cells": 3, "gaps_posted": 3},
        "exit": {"rows_expected": 1, "rows_filled": 1, "absent_cells": 1, "gaps_posted": 1},
        "actor": {"rows_expected": 1, "rows_filled": 1, "absent_cells": 1, "gaps_posted": 0},
    }
    assert summary["gaps_posted"] == 4 and summary["gaps_ledgered"] == 4
    assert summary["accounted"] == {"finding": 1, "tier": 1, "rejected": 1, "missing": 1}
    assert summary["check_gaps_left"] == 0 and summary["function_matrix_calls"] == 4
    assert summary["valid"] is False
    assert summary["harness_failure"] == ["guard matrix filled 2 of 3 inventory rows"]


def test_matrix_summary_flags_a_short_ledger(tmp_path):
    room = matrix_run(tmp_path, "")
    room[0]["body"] += "\n- Vault.claim() | present | present"
    (tmp_path / "ledger.json").write_text(json.dumps([{"id": "GX-1"}]))
    summary = hive_rs.matrix_summary(tmp_path, room, {})
    assert summary["harness_failure"] == ["clerk ledgered 1 of 4 posted gaps"]
    assert summary["accounted"]["missing"] == 1


TOY_INCIDENT = """
id = "toy"
name = "Toy vault"

[[vectors]]
id = "V-1"
title = "entry has no bound"
file = "ToyVault"
functions = ["enter"]
mechanism_any = ["no upper bound"]
min_severity = "medium"
"""


def test_matrices_only_room_credits_the_matrix_seat(tmp_path):
    hive_dir = tmp_path / "hive"
    hive_dir.mkdir()
    rows = [
        {"seq": 1, "seat": "guard", "kind": "post",
         "body": "## GAPS\n- GX-1 | ToyVault.sol:7 ToyVault.enter | Bounds | no upper bound on v"},
        {"seq": 2, "seat": "conductor", "kind": "system", "body": "Blind round complete"},
    ]
    (hive_dir / "room.jsonl").write_text("\n".join(json.dumps(r) for r in rows) + "\n")
    hive_rs.write_funnel(tmp_path, tomllib.loads(TOY_INCIDENT))
    (vector,) = json.loads((tmp_path / "funnel.json").read_text())["vectors"]
    assert vector["raised_by"] == "guard" and vector["first_stage"] == "blind"
    assert vector["report"]["verdict"] == "MISS" and not vector["detected"]
    assert "report" not in json.loads((tmp_path / "funnel.json").read_text())["stages"]


def test_matrices_only_run_is_not_graded(tmp_path):
    proc = start_driver(tmp_path, "complete", solo=True, matrix="only")
    _, err = proc.communicate(timeout=60)
    assert proc.returncode == 0, err
    (run_dir,) = (tmp_path / "runs" / "morpho-bpa-2026").glob("*-hivers-solo-matrices")
    seen = json.loads((run_dir / "hive" / "seen.json").read_text())
    assert seen["vars"]["matrix_only"] == "on" and seen["vars"]["matrices"] == "on"
    assert seen["vars"]["matrix"] == "off" and seen["vars"]["inventory_rows"] == "0"
    meta = json.loads((run_dir / "run.json").read_text())
    assert meta["graded"] is False and meta["not_graded"] == "matrix_only"
    assert meta["matrix_mode"] == "only" and meta["matrix"]["gaps_ledgered"] is None
    assert meta["matrix"]["harness_failure"] == ["inventory has no rows"]
    assert (run_dir / "FUNNEL.md").exists() and not (tmp_path / "collected").exists()


GAP_ACCOUNTING = """### H-1: a
LEDGER ACCOUNTING
GX-1 -> H-1
EX-1 -> trust tier L-1
AX-1 -> REJECTED src/A.sol:3 `uint256 public elapsed = block.timestamp - 100;`
AX-2 -> REJECTED
"""


def test_gap_accounting_forms_against_the_real_check(tmp_path):
    fake = Path(hive()).with_name("hive-fake-agent")
    if not fake.exists():
        pytest.skip(f"no {fake}: cargo build -p hive-fake-agent in the harness")
    solo = tomllib.loads(SOLO.read_text())
    ledger_phase = next(p for p in solo["phases"] if p["kind"] == "ledger")
    check_phase = next(p for p in solo["phases"] if p["kind"] == "check")
    ws = tmp_path / "ws" / "src"
    ws.mkdir(parents=True)
    (ws / "A.sol").write_text("pragma solidity ^0.8.0;\ncontract A {\n"
                              "    uint256 public elapsed = block.timestamp - 100;\n}\n")
    gaps = [{"id": g, "title": "t", "file": "src/A.sol:3"}
            for g in ("GX-1", "EX-1", "AX-1", "AX-2", "GX-10")]
    rules = tmp_path / "rules.json"
    rules.write_text(json.dumps([
        {"match": "GAPS-PROBE", "script": {"op": "echo", "text": json.dumps({"gaps": gaps})}},
        {"match": "PROBE", "script": {"op": "echo", "text": GAP_ACCOUNTING}}]))

    def table(d):
        return "\n".join(f"{k} = {json.dumps(v)}" for k, v in d.items() if k not in ("when",))

    playbook = tmp_path / "probe.toml"
    playbook.write_text(f"""schema = "hive.playbook/1"
name = "probe"
brief = "probe"
[defaults]
command = [{json.dumps(str(fake))}]
env = {{ HIVE_FAKE_SCRIPT = {json.dumps(str(rules))} }}
[[seats]]
name = "clerk"
role = "clerk"
[[seats]]
name = "solo"
role = "solo"
[prompts]
gaps = "GAPS-PROBE"
report = "REPORT-PROBE"
report_ledger = " {{ledger}}"
fix = "FIX-PROBE {{gaps}}"
[[phases]]
{table(ledger_phase)}
[[phases]]
kind = "report"
id = "report"
seat = "solo"
prompt = "report"
ledger_prompt = "report_ledger"
[[phases]]
{table(check_phase)}
""")
    done = subprocess.run([hive(), "run", str(playbook), "--workspace", str(tmp_path / "ws"),
                           "--run-dir", str(tmp_path / "run")], capture_output=True, text=True,
                          check=False, timeout=120)
    assert done.returncode == 0, done.stderr
    events = [json.loads(line) for line in (tmp_path / "run" / "events.jsonl").read_text()
              .splitlines()]
    (left,) = [e["fields"]["gaps"] for e in events if e["event"] == "check"]
    assert sorted(g.split()[0] for g in left) == ["AX-2", "GX-10"], left
