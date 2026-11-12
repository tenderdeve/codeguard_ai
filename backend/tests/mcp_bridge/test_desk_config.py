"""Offline checks on the desk config: OpenCompany company bundle and hive playbook."""

from __future__ import annotations

import re
import shutil
import subprocess
import tomllib
from pathlib import Path

import pytest

DESK = Path(__file__).resolve().parents[3] / "desk"
COMPANY = DESK / "codeguard_audit"
PLAYBOOK = DESK / "hive" / "desk-review.toml"
START_SCRIPT = DESK / "start-hive-serve.sh"
MODEL = "claude-opus-5-5"
TOKEN_LIKE = re.compile(r"bearer|token|\b[0-9a-f]{32,}\b|\b[A-Za-z0-9_\-]{40,}\b", re.IGNORECASE)
SECRET_TEXT = re.compile(
    r"bearer|authorization|_token|token\s*=|\{[^}]*token[^}]*\}|\b[0-9a-f]{32,}\b", re.IGNORECASE
)


def _load(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def _seat_options() -> dict:
    return _load(PLAYBOOK)["defaults"]["meta"]["claudeCode"]["options"]


def _agents() -> dict[str, dict]:
    return {p.stem: _load(p) for p in sorted((COMPANY / "agents").glob("*.toml"))}


def test_lead_is_the_only_default_harness_and_runs_opus_over_acp():
    harnesses = _load(COMPANY / "company.toml")["harness"]
    defaults = [h for h in harnesses if h.get("default")]
    assert [h["id"] for h in defaults] == ["lead"]
    assert defaults[0]["kind"] == "acp"
    assert defaults[0]["acp"] == {"transport": "local", "agent": "claude", "model": MODEL}


def test_no_harness_is_built_in_or_carries_inference():
    harnesses = _load(COMPANY / "company.toml")["harness"]
    assert all(h["kind"] != "built_in" for h in harnesses)
    assert all("inference" not in h for h in harnesses)


def test_hive_mcp_server_names_an_auth_secret_and_has_no_token_text():
    servers = {s["name"]: s for s in _load(COMPANY / "company.toml")["mcp_server"]}
    hive = servers["hive"]
    assert hive["endpoint"] == "http://127.0.0.1:8930/mcp"
    assert hive["auth_secret"] == "mcp/hive/auth"
    assert "headers" not in hive
    assert set(hive["read_only_tools"]) == {
        "playbook_list",
        "playbook_validate",
        "run_status",
        "run_events",
        "run_result",
    }
    for value in (hive["endpoint"], hive["description"], *hive["read_only_tools"]):
        assert not TOKEN_LIKE.search(value), value


def test_group_chat_turn_timeout_is_at_least_1800():
    routing = _load(COMPANY / "company.toml")["group_chat"][0]["routing"]
    assert routing["turn_timeout_secs"] >= 1800


def test_manifest_grants_mcp_hive_only_to_the_lead():
    """Manifest grant only: OpenCompany passes no MCP servers to ACP seats, so every
    ACP seat sees hive once it is registered at user scope (desk/SETUP.md)."""
    agents = _agents()
    lead = agents["lead_auditor"]
    assert lead["harness"] == "lead"
    assert "mcp:hive" in lead["tools"]
    granted = {
        n for n, a in agents.items() if n != "lead_auditor" and "mcp:hive" in a.get("tools", [])
    }
    assert granted == set()


def test_lead_description_names_hive_workflow_and_proof_gate():
    text = _agents()["lead_auditor"]["description"]
    for needle in (
        "desk-review",
        "hive-targets",
        "CANDIDATE",
        "create_proof_of_code_and_test",
        "verify_finding",
        "run_cancel",
    ):
        assert needle in text


def test_desk_review_seats_get_read_grep_glob_no_settings_no_ambient_mcp():
    options = _seat_options()
    assert options["tools"] == ["Read", "Grep", "Glob"]
    assert options["settingSources"] == []
    assert options["extraArgs"]["strict-mcp-config"] == "@null"


def test_desk_review_has_no_mcp_entries_meta_overrides_or_client_vars():
    playbook = _load(PLAYBOOK)
    layers = [playbook["defaults"], *playbook["roles"].values(), *playbook["seats"]]
    assert all("mcp" not in layer for layer in layers)
    assert all("meta" not in layer for layer in layers[1:])
    assert playbook["serve"]["client_vars"] == []


def test_desk_review_text_has_no_secret_shaped_strings():
    assert not SECRET_TEXT.search(PLAYBOOK.read_text(encoding="utf-8"))


def test_desk_review_denies_secret_and_held_out_paths():
    deny = set(_seat_options()["settings"]["permissions"]["deny"])
    assert {
        "Read(//Users/you/Work/.codeguard-desk.env)",
        "Read(~/.claude.json)",
        "Read(~/.claude/**)",
        "Read(~/.ssh/**)",
        "Read(**/.env*)",
        "Read(//Users/you/Work/hack-bench-archive-2026-11/**)",
        "Read(//Users/you/Work/targets/resupply-held-out/**)",
        "Read(**/audit-report/**)",
    } <= deny


def test_desk_review_seat_roles_and_phase_order():
    playbook = _load(PLAYBOOK)
    seats = {s["name"]: s["role"] for s in playbook["seats"]}
    assert seats == {
        "math": "reviewer",
        "ordering": "reviewer",
        "users": "reviewer",
        "integrations": "reviewer",
        "host": "host",
        "lead": "lead",
    }
    assert set(playbook["vars"]["facet"]) == {"math", "ordering", "users", "integrations"}
    assert [p["kind"] for p in playbook["phases"]] == [
        "blind",
        "round",
        "discuss",
        "ledger",
        "report",
        "check",
    ]


def test_desk_review_lead_pins_opus_via_env_with_sonnet_fallback():
    lead = _load(PLAYBOOK)["roles"]["lead"]
    assert "model" not in lead
    assert lead["env"] == {"ANTHROPIC_MODEL": MODEL}
    assert lead["fallback_model"] == "sonnet"


def test_desk_cards_do_not_name_codeguard_tools():
    for card in ("lead", "host", "reviewer"):
        text = (PLAYBOOK.parent / "cards" / f"{card}.md").read_text(encoding="utf-8")
        assert "audit_checklist" not in text
        assert "trace_calls" not in text


def test_start_script_defaults_to_hive_targets_and_never_sources_the_env_file():
    text = START_SCRIPT.read_text(encoding="utf-8")
    assert 'HIVE_WORKSPACE_ROOT="${HIVE_WORKSPACE_ROOT:-/Users/you/Work/hive-targets}"' in text
    assert not re.search(r'^\s*(\.|source)\s+"?\$DESK_ENV_FILE', text, re.MULTILINE)


def test_start_script_is_executable_in_git():
    if shutil.which("git") is None:
        pytest.skip("git not installed")
    out = subprocess.run(
        ["git", "ls-files", "-s", START_SCRIPT.name],
        cwd=START_SCRIPT.parent,
        capture_output=True,
        text=True,
        check=False,
    )
    if out.returncode != 0 or not out.stdout:
        pytest.skip("not a git checkout")
    assert out.stdout.split()[0] == "100755"
