"""Offline checks on the desk config: OpenCompany company bundle and hive playbook."""

from __future__ import annotations

import re
import subprocess
import tomllib
from pathlib import Path

DESK = Path(__file__).resolve().parents[3] / "desk"
COMPANY = DESK / "codeguard_audit"
PLAYBOOK = DESK / "hive" / "desk-review.toml"
MODEL = "claude-opus-5-5"
SECRET_TEXT = re.compile(
    r"bearer|authorization|_token|token\s*=|\{[^}]*token[^}]*\}|\b[0-9a-f]{32,}\b", re.IGNORECASE
)


def _load(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def _seat_options() -> dict:
    return _load(PLAYBOOK)["defaults"]["meta"]["claudeCode"]["options"]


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
    assert not SECRET_TEXT.search(hive["description"])


def test_manifest_grants_mcp_hive_only_to_the_lead():
    agents = {p.stem: _load(p) for p in (COMPANY / "agents").glob("*.toml")}
    assert agents["lead_auditor"]["harness"] == "lead"
    granted = {n for n, a in agents.items() if "mcp:hive" in a.get("tools", [])}
    assert granted == {"lead_auditor"}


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


def test_desk_review_seats_answer_permission_requests_by_workspace_policy():
    playbook = _load(PLAYBOOK)
    assert playbook["defaults"]["permission"] == "workspace"
    layers = [*playbook["roles"].values(), *playbook["seats"]]
    assert all("permission" not in layer for layer in layers)


def test_desk_review_denies_secret_and_held_out_paths():
    assert _seat_options()["settings"]["permissions"]["deny"] == [
        "Read(~/Work/.codeguard-desk.env)",
        "Read(~/.claude.json)",
        "Read(~/.claude/**)",
        "Read(~/.ssh/**)",
        "Read(**/.env*)",
        "Read(~/Work/hack-bench-archive-2026-11/**)",
        "Read(~/Work/held-out-quarantine/**)",
        "Read(~/Work/hive-runs/**)",
        "Read(**/audit-report/**)",
    ]


def test_desk_review_lead_pins_opus_via_env_with_sonnet_fallback():
    lead = _load(PLAYBOOK)["roles"]["lead"]
    assert "model" not in lead
    assert lead["env"] == {"ANTHROPIC_MODEL": MODEL}
    assert lead["fallback_model"] == "sonnet"


def test_start_script_is_executable_in_git():
    out = subprocess.run(
        ["git", "ls-files", "-s", "start-hive-serve.sh"],
        cwd=DESK,
        capture_output=True,
        text=True,
        check=True,
    )
    assert out.stdout.split()[0] == "100755"
