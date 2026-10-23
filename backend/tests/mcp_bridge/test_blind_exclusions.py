"""Blind-run exclusions in the audit MCP bridge.

A benchmark target often ships its own answer key (prior audits, disclosures)
and its own incident sits in the precedent corpus. ``AUDIT_MCP_EXCLUDE`` and
``AUDIT_PRECEDENT_EXCLUDE`` withhold both from the desk's seats.
"""

from __future__ import annotations

import json
from typing import Any

import pytest

from mcp_bridge import server


@pytest.fixture
def repo(tmp_path, monkeypatch):
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Pair.sol").write_text("contract Pair {}")
    (tmp_path / "audits").mkdir()
    (tmp_path / "audits" / "Prior.sol").write_text("contract PriorAuditNote {}")
    (tmp_path / "audits" / "report.pdf").write_text("%PDF answer key")
    (tmp_path / "docs" / "disclosures").mkdir(parents=True)
    (tmp_path / "docs" / "disclosures" / "Hack.sol").write_text("contract Disclosed {}")
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    monkeypatch.delenv("AUDIT_PRECEDENT_EXCLUDE", raising=False)
    return tmp_path


@pytest.mark.usefixtures("repo")
def test_without_exclude_everything_is_readable():
    assert "PriorAuditNote" in server.tool_read_file({"path": "audits/Prior.sol"})
    listing = server.tool_list_contracts({})
    assert "audits/Prior.sol" in listing


@pytest.mark.usefixtures("repo")
def test_excluded_directory_is_refused_and_unlisted(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/,disclosures/")
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_read_file({"path": "audits/Prior.sol"})
    # Directory patterns match at any depth.
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_read_file({"path": "docs/disclosures/Hack.sol"})
    listing = server.tool_list_contracts({})
    assert "audits/" not in listing
    assert "disclosures" not in listing
    assert "src/Pair.sol" in listing
    # In-scope code still reads.
    assert "contract Pair" in server.tool_read_file({"path": "src/Pair.sol"})


@pytest.mark.usefixtures("repo")
def test_glob_and_path_tricks_are_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "*.pdf,audits/")
    for path in ("audits/report.pdf", "./audits/report.pdf", "src/../audits/Prior.sol"):
        with pytest.raises(server.ToolError, match="withheld"):
            server.tool_read_file({"path": path})


def test_directory_pattern_does_not_match_file_name(repo, monkeypatch):
    (repo / "src" / "audits").write_text("not a dir")  # a file literally named audits
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    assert "not a dir" in server.tool_read_file({"path": "src/audits"})


@pytest.mark.usefixtures("repo")
def test_precedent_path_argument_honours_exclude(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_match_historical_exploits({"path": "audits/Prior.sol"})


class _FakeResponse:
    def __init__(self, body: dict[str, Any]):
        self._raw = json.dumps(body).encode()

    def read(self) -> bytes:
        return self._raw

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def _capture_precedent_call(monkeypatch, matches: list[dict]) -> list[dict]:
    sent: list[dict] = []

    def fake_urlopen(req, timeout=None):  # noqa: ARG001 - urlopen signature
        sent.append(json.loads(req.data.decode()))
        return _FakeResponse({"matches": matches})

    monkeypatch.setattr(server.urllib.request, "urlopen", fake_urlopen)
    return sent


MATCHES = [
    {"name": "ResupplyFi", "external_id": "2025-06-resupplyfi", "score": 0.86},
    {"name": "Rikkei", "external_id": "2022-04-rikkei", "score": 0.78},
]


@pytest.mark.usefixtures("repo")
def test_precedent_exclude_is_sent_and_enforced(monkeypatch):
    monkeypatch.setenv("AUDIT_PRECEDENT_EXCLUDE", "2025-06-resupplyfi")
    sent = _capture_precedent_call(monkeypatch, MATCHES)
    out = server.tool_match_historical_exploits({"hypothesis": "oracle manipulation"})
    assert sent[0]["exclude_external_ids"] == ["2025-06-resupplyfi"]
    # Even if the service ignores the field, the bridge drops the withheld match.
    assert "ResupplyFi" not in out
    assert "Rikkei" in out


@pytest.mark.usefixtures("repo")
def test_precedent_without_exclude_is_unchanged(monkeypatch):
    sent = _capture_precedent_call(monkeypatch, MATCHES)
    out = server.tool_match_historical_exploits({"hypothesis": "oracle manipulation"})
    assert "exclude_external_ids" not in sent[0]
    assert "ResupplyFi" in out
