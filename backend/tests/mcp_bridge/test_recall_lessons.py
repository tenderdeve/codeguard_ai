"""recall_lessons: anchored, capped, withholds incident terms, soft-fails."""

from __future__ import annotations

import io
import json
import urllib.error

import pytest

from mcp_bridge import server

GENERIC = {
    "title": "Donation inflates share price",
    "pattern": "Share price reads the raw token balance.",
    "check": "Test a donation before the first deposit.",
    "source_id": "c4:2024-05-acmelend:H-01",
}
LEAKY = [
    {**GENERIC, "title": "Resupply-style pair inflation", "source_id": "c4:a:H-01"},
    {**GENERIC, "check": "Compare with the Sherlock judging repo.", "source_id": "c4:b:M-01"},
    GENERIC,
]


@pytest.fixture
def repo(tmp_path, monkeypatch):
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Pair.sol").write_text("contract Pair { function swap() external {} }")
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    for name in ("AUDIT_MCP_EXCLUDE", "AUDIT_PRECEDENT_EXCLUDE", "AUDIT_LESSON_BLOCK"):
        monkeypatch.delenv(name, raising=False)
    return tmp_path


def _serve(monkeypatch, lessons: list[dict]) -> list[tuple[str, dict]]:
    sent: list[tuple[str, dict]] = []

    def fake_urlopen(req, timeout=None):  # noqa: ARG001 - urlopen signature
        sent.append((req.full_url, json.loads(req.data.decode())))
        return io.BytesIO(json.dumps({"lessons": lessons}).encode())

    monkeypatch.setattr(server.urllib.request, "urlopen", fake_urlopen)
    return sent


@pytest.mark.usefixtures("repo")
@pytest.mark.parametrize("anchor", ["", "swap", "Pair.missing"])
def test_lesson_lookup_without_a_code_anchor_is_refused(monkeypatch, anchor):
    _serve(monkeypatch, [GENERIC])
    with pytest.raises(server.ToolError, match="anchor|Anchor"):
        server.tool_recall_lessons({"anchor": anchor, "focus": "share price"})


@pytest.mark.usefixtures("repo")
def test_lesson_lookup_needs_a_focus(monkeypatch):
    _serve(monkeypatch, [GENERIC])
    with pytest.raises(server.ToolError, match="focus"):
        server.tool_recall_lessons({"anchor": "Pair.swap"})


@pytest.mark.usefixtures("repo")
def test_lessons_are_queried_on_the_lessons_route_and_capped(monkeypatch, capsys):
    sent = _serve(monkeypatch, [{**GENERIC, "pattern": "x" * 900, "source_id": f"c4:{i}"} for i in range(9)])
    out = server.tool_recall_lessons({"anchor": "src/Pair.sol:swap", "focus": "share price", "top_k": 50})
    url, body = sent[0]
    assert url.endswith("/internal/precedents/lessons")
    assert body["query"] == "swap: share price"
    assert len(out) <= server.LESSONS_MAX_OUTPUT_CHARS and out.endswith("[truncated]")
    assert out.count("Pattern:") <= server.LESSONS_TOP_K_MAX
    assert body["top_k"] == server.LESSONS_TOP_K_MAX
    capsys.readouterr()
    server.tool_recall_lessons({"anchor": "Pair.swap", "focus": "share price", "top_k": "many"})
    assert "lessons shown 3 withheld 0" in capsys.readouterr().out


@pytest.mark.usefixtures("repo")
def test_withheld_and_leak_terms_are_blocked_and_logged(monkeypatch, capsys):
    monkeypatch.setenv("AUDIT_PRECEDENT_EXCLUDE", "resupply")
    monkeypatch.setenv("AUDIT_LESSON_BLOCK", "sherlock,hack-bench")
    _serve(monkeypatch, LEAKY)
    out = server.tool_recall_lessons({"anchor": "Pair.swap", "focus": "share price"})
    assert "resupply" not in out.lower() and "sherlock" not in out.lower()
    assert "c4:2024-05-acmelend:H-01" in out
    assert "lessons shown 1 withheld 2" in capsys.readouterr().out


@pytest.mark.usefixtures("repo")
def test_lessons_soft_fail_when_the_service_is_down(monkeypatch, capsys):
    def down(*_a, **_k):
        raise urllib.error.URLError("connection refused")

    monkeypatch.setattr(server.urllib.request, "urlopen", down)
    out = server.tool_recall_lessons({"anchor": "Pair.swap", "focus": "share price"})
    assert "unavailable" in out
    assert "lessons unavailable" in capsys.readouterr().out
