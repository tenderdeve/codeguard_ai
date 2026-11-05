"""Offline checks on the desk config: OpenCompany company bundle and hive playbook."""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

DESK = Path(__file__).resolve().parents[3] / "desk"
COMPANY = DESK / "codeguard_audit"
PLAYBOOK = DESK / "hive" / "desk-review.toml"
MODEL = "claude-opus-5-5"
TOKEN_LIKE = re.compile(r"bearer|token|\b[0-9a-f]{32,}\b|\b[A-Za-z0-9_\-]{40,}\b", re.IGNORECASE)
SECRET_TEXT = re.compile(
    r"bearer|authorization|_token|token\s*=|\{[^}]*token[^}]*\}|\b[0-9a-f]{32,}\b", re.IGNORECASE
)


def _load(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def _agents() -> dict[str, dict]:
    return {p.stem: _load(p) for p in sorted((COMPANY / "agents").glob("*.toml"))}


def test_lead_is_the_only_default_harness_and_runs_opus_over_acp():
    harnesses = _load(COMPANY / "company.toml")["harness"]
    defaults = [h for h in harnesses if h.get("default")]
    assert [h["id"] for h in defaults] == ["lead"]
    lead = defaults[0]
    assert lead["kind"] == "acp"
    assert lead["acp"] == {"transport": "local", "agent": "claude", "model": MODEL}
    assert all(h["kind"] != "built_in" for h in harnesses)
    assert all("inference" not in h for h in harnesses)


def test_hive_mcp_server_names_a_secret_and_carries_no_token():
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


def test_group_chat_turn_timeout_covers_a_hive_turn():
    routing = _load(COMPANY / "company.toml")["group_chat"][0]["routing"]
    assert routing["turn_timeout_secs"] >= 1800


def test_only_the_lead_is_granted_hive():
    agents = _agents()
    lead = agents["lead_auditor"]
    assert lead["harness"] == "lead"
    assert "mcp:hive" in lead["tools"]
    others = {
        name
        for name, a in agents.items()
        if name != "lead_auditor" and "mcp:hive" in a.get("tools", [])
    }
    assert others == set()


def test_lead_description_keeps_the_proof_gate():
    text = _agents()["lead_auditor"]["description"]
    for needle in (
        "desk-review",
        "CANDIDATE",
        "create_proof_of_code_and_test",
        "verify_finding",
        "run_cancel",
    ):
        assert needle in text


def test_desk_review_playbook_is_read_only_and_secret_free():
    raw = PLAYBOOK.read_text(encoding="utf-8")
    playbook = tomllib.loads(raw)
    assert playbook["schema"] == "hive.playbook/1"
    assert playbook["name"] == "desk-review"
    options = playbook["defaults"]["meta"]["claudeCode"]["options"]
    assert options["extraArgs"]["strict-mcp-config"] == "@null"
    assert options["settingSources"] == []
    assert options["tools"] == ["Read", "Grep", "Glob"]
    layers = [playbook["defaults"], *playbook["roles"].values(), *playbook["seats"]]
    assert all("mcp" not in layer for layer in layers)
    assert all("meta" not in layer for layer in layers[1:])
    assert playbook["serve"]["client_vars"] == []
    assert not SECRET_TEXT.search(raw)


def test_desk_review_seats_and_lead_model():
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
    lead = playbook["roles"]["lead"]
    assert lead["env"] == {"ANTHROPIC_MODEL": MODEL}
    assert lead["fallback_model"] == "sonnet"
    assert set(playbook["vars"]["facet"]) == {"math", "ordering", "users", "integrations"}
    assert [p["kind"] for p in playbook["phases"]] == [
        "blind",
        "round",
        "discuss",
        "ledger",
        "report",
        "check",
    ]
    for card in ("lead", "host", "reviewer"):
        text = (PLAYBOOK.parent / "cards" / f"{card}.md").read_text(encoding="utf-8")
        assert "audit_checklist" not in text
        assert "trace_calls" not in text
