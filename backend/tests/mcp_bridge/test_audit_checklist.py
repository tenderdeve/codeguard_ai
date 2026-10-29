"""The audit checklist served by the MCP bridge."""

from __future__ import annotations

from mcp_bridge import server


def test_checklist_tool_is_listed_and_returns_the_file(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    names = [t["name"] for t in server.dispatch("tools/list", {})["tools"]]
    assert names[0] == "audit_checklist"
    out = server.dispatch("tools/call", {"name": "audit_checklist", "arguments": {}})
    assert out["isError"] is False
    assert out["content"][0]["text"] == server.CHECKLIST_PATH.read_text(encoding="utf-8")
    assert list(tmp_path.iterdir()) == []


def test_initialize_carries_the_checklist_as_instructions():
    result = server.dispatch("initialize", {})
    assert result["instructions"] == server.audit_checklist_text()
    assert "## Proof policy" in result["instructions"]
