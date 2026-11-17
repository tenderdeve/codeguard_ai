"""read_file and trace_calls locations resolve the way the harness's quote_exists check does."""

from __future__ import annotations

import re

import pytest

from mcp_bridge import server

WINDOW = 3
GUTTER = re.compile(r"^ *(\d+)\| (.*)$")
TRACE_ROW = re.compile(r"^\s*(?:// )?([\w./-]+\.sol):(\d+)  (.*)$")

VAULT = """pragma solidity ^0.8.0;\r
/* header\f old-mac\r eol
   comment */\r
contract Vault {\r
    uint256 public fees;\r
    function deposit(uint256 v) external {\r
        _accrue();\r
        fees += v;\r
    }\r
    function _accrue() internal {\r
        fees += 1;\r
    }\r
}\r
"""


def harness_lines(root, path: str) -> list[str]:
    lines = (root / path).read_bytes().decode().replace("\r\n", "\n").split("\n")
    return lines[:-1] if lines[-1] == "" else lines


def quote_exists(root, path: str, line: int, quote: str) -> bool:
    lines = harness_lines(root, path)
    if not 1 <= line <= len(lines):
        return False
    lo, hi = max(line - WINDOW - 1, 0), min(line + WINDOW, len(lines))
    return " ".join(quote.split()) in " ".join("\n".join(lines[lo:hi]).split())


@pytest.fixture(autouse=True)
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    server._SOURCES.clear()
    (tmp_path / "silo" / "contracts").mkdir(parents=True)
    (tmp_path / "silo" / "contracts" / "Vault.sol").write_bytes(VAULT.encode())
    filler = "".join(f"    uint256 internal c{i};\n" for i in range(300))
    (tmp_path / "silo" / "contracts" / "Big.sol").write_text(
        f"contract Big {{\n{filler}    function f() external {{ c7 = 1; }}\n}}\n"
    )
    return tmp_path


def test_every_numbered_row_minus_its_gutter_checks_out(repo):
    for name in ("Vault.sol", "Big.sol"):
        out = server.tool_read_file({"path": f"silo/contracts/{name}", "start_line": 2})
        path = re.match(r"// (\S+) \(", out).group(1)
        assert path == f"silo/contracts/{name}"
        rows = [GUTTER.match(r).groups() for r in out.split("\n")[1:] if r]
        assert rows and int(rows[0][0]) == 2
        lines = harness_lines(repo, path)
        assert [code for _, code in rows] == lines[int(rows[0][0]) - 1 : int(rows[-1][0])]
        for number, code in rows:
            if len(code.split()) and len("".join(code.split())) >= 12:
                assert quote_exists(repo, path, int(number), code), (number, code)


def test_a_quote_cited_against_a_miscounted_line_fails(repo):
    out = server.tool_read_file({"path": "silo/contracts/Big.sol", "start_line": 302, "end_line": 302})
    number, code = GUTTER.match(out.splitlines()[1]).groups()
    assert quote_exists(repo, "silo/contracts/Big.sol", int(number), code)
    assert not quote_exists(repo, "silo/contracts/Big.sol", int(number) - 20, code)


def test_trace_rows_are_canonical_path_line_and_check_out(repo):
    out = server.tool_trace_calls({"path": "./silo/contracts/Vault.sol", "function": "deposit"})
    rows = [TRACE_ROW.match(r) for r in out.splitlines() if TRACE_ROW.match(r)]
    assert [m.group(1) for m in rows] == ["silo/contracts/Vault.sol"] * len(rows)
    assert ("6", "function deposit(uint256 v) external") in [(m.group(2), m.group(3)) for m in rows]
    lines = harness_lines(repo, "silo/contracts/Vault.sol")
    for m in rows[1:]:
        assert lines[int(m.group(2)) - 1].strip() == m.group(3)
        assert quote_exists(repo, m.group(1), int(m.group(2)), m.group(3)), m.group(0)
    assert "silo/contracts/Vault.sol:7  _accrue();" in out
    assert "silo/contracts/Vault.sol:11  fees += 1;" in out
