"""read_file paging and list_contracts summaries in the audit MCP bridge."""

from __future__ import annotations

import re

import pytest

from mcp_bridge import server


@pytest.fixture
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    monkeypatch.setattr(server, "MAX_OUTPUT_CHARS", 200)
    return tmp_path


GUTTER = re.compile(r"^ *(\d+)\| (.*)$")


def _rows(out):
    return [GUTTER.match(row).groups() for row in out.splitlines()[1:] if GUTTER.match(row)]


def test_short_file_is_returned_whole_and_numbered(repo):
    (repo / "A.sol").write_text("pragma solidity ^0.8.0;\ncontract A {}\n")
    out = server.tool_read_file({"path": "A.sol"})
    assert out.splitlines()[1:] == ["1| pragma solidity ^0.8.0;", "2| contract A {}"]


def test_gutter_is_padded_to_the_total_line_count(repo):
    (repo / "A.sol").write_text("".join(f"line {i}\n" for i in range(1, 1041)))
    out = server.tool_read_file({"path": "A.sol", "start_line": 211, "end_line": 211})
    assert out.splitlines()[1:] == [" 211| line 211"]


def test_header_names_the_canonical_path_range_and_total(repo):
    (repo / "pkg" / "contracts").mkdir(parents=True)
    (repo / "pkg" / "contracts" / "V.sol").write_text("a\nb\nc\nd\n")
    out = server.tool_read_file({"path": "./pkg//contracts/V.sol", "start_line": 2, "end_line": 3})
    header = out.splitlines()[0]
    assert header.startswith("// pkg/contracts/V.sol (lines 2-3 of 4; cite as pkg/contracts/V.sol:<n>")
    assert _rows(out) == [("2", "b"), ("3", "c")]
    assert "not shown" not in out


def test_end_line_before_start_line_is_an_error(repo):
    (repo / "A.sol").write_text("a\nb\nc\n")
    with pytest.raises(server.ToolError, match="before start_line"):
        server.tool_read_file({"path": "A.sol", "start_line": 3, "end_line": 2})


def test_long_file_pages_without_losing_lines(repo):
    lines = [f"uint256 constant C{i} = {i};\n" for i in range(40)]
    (repo / "Big.sol").write_text("".join(lines))
    seen, start = [], 1
    for _ in range(40):
        out = server.tool_read_file({"path": "Big.sol", "start_line": start})
        seen += _rows(out)
        nxt = re.search(r"start_line=(\d+)\]$", out)
        if not nxt:
            break
        start = int(nxt.group(1))
    assert [int(n) for n, _ in seen] == list(range(1, 41))
    assert "".join(code + "\n" for _, code in seen) == "".join(lines)
    assert "C39 = 39" in out


def test_start_line_past_end_is_an_error(repo):
    (repo / "A.sol").write_text("a\nb\n")
    with pytest.raises(server.ToolError, match="past the end"):
        server.tool_read_file({"path": "A.sol", "start_line": 9})


def test_big_listing_summarises_and_under_narrows(repo, monkeypatch):
    monkeypatch.setattr(server, "MAX_OUTPUT_CHARS", 700)
    for pkg in ("core", "vaults"):
        d = repo / pkg / "contracts"
        d.mkdir(parents=True)
        for i in range(10):
            (d / f"Contract{i}.sol").write_text("contract X {}")
    (repo / "gitmodules" / "oz").mkdir(parents=True)
    (repo / "gitmodules" / "oz" / "ERC20.sol").write_text("contract E {}")
    full = server.tool_list_contracts({})
    assert "too many" in full and "vaults/  (10 files)" in full
    assert "gitmodules" not in full
    one = server.tool_list_contracts({"under": "vaults/contracts"})
    assert "vaults/contracts/Contract9.sol" in one and "core/" not in one


def test_paging_and_listing_respect_exclusions(repo, monkeypatch):
    (repo / "src").mkdir()
    (repo / "src" / "A.sol").write_text("contract A {}\n")
    (repo / "src" / "audits").mkdir()
    (repo / "src" / "audits" / "Note.sol").write_text("contract N {}\n" * 50)
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "audits/")
    listing = server.tool_list_contracts({"under": "src"})
    assert "A.sol" in listing and "Note.sol" not in listing
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_list_contracts({"under": "src/audits"})
    with pytest.raises(server.ToolError, match="withheld"):
        server.tool_read_file({"path": "src/audits/Note.sol", "start_line": 5})
