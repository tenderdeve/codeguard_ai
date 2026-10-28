"""read_file paging and list_contracts summaries in the audit MCP bridge."""

from __future__ import annotations

import re

import pytest

from mcp_bridge import server


@pytest.fixture
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.setattr(server, "MAX_OUTPUT_CHARS", 200)
    return tmp_path


def test_short_file_is_returned_whole(repo):
    (repo / "A.sol").write_text("contract A {}\n")
    out = server.tool_read_file({"path": "A.sol"})
    assert out == "// A.sol\ncontract A {}\n"


def test_long_file_pages_without_losing_lines(repo):
    lines = [f"uint256 constant C{i} = {i};\n" for i in range(40)]
    (repo / "Big.sol").write_text("".join(lines))
    seen, start = [], 1
    for _ in range(40):
        out = server.tool_read_file({"path": "Big.sol", "start_line": start})
        body = out.split("\n", 1)[1]
        nxt = re.search(r"start_line=(\d+)\]$", body)
        seen.append(body[: nxt.start()].rsplit("\n... [", 1)[0] if nxt else body)
        if not nxt:
            break
        start = int(nxt.group(1))
    joined = "".join(s if s.endswith("\n") else s + "\n" for s in seen)
    assert joined == "".join(lines)
    assert "C39 = 39" in out


def test_start_line_past_end_is_an_error(repo):
    (repo / "A.sol").write_text("a\nb\n")
    with pytest.raises(server.ToolError, match="past the end"):
        server.tool_read_file({"path": "A.sol", "start_line": 9})

