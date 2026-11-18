"""read_file and trace_calls locations resolve the way the harness's quote_exists check does."""

from __future__ import annotations

import itertools
import re
from pathlib import Path

import pytest

from mcp_bridge import server

WINDOW = 3
GUTTER = re.compile(r"^ *(\d+)\| (.*)$")
TRACE_ROW = re.compile(r"^\s*(?:// )?([\w./-]+\.sol):(\d+)  (.*)$")
EVIDENCE_CARD = Path(__file__).parents[3] / "benchmarks/hack-bench/hive_pack/cards/evidence.md"
EXAMPLE_ROW = re.compile(r"^ {6}([\w./-]+\.sol):(\d+) `([^`]+)`$")
REF = re.compile(r"([\w./-]+\.sol):(\d+)")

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


def post_quotes_check(root, text: str) -> bool:
    rows = text.split("\n")
    for at, row in enumerate(rows):
        for quote in re.findall(r"`([^`]+)`", row):
            if len("".join(quote.split())) < 12:
                continue
            anchors = [m for r in rows[max(at - 1, 0) : at + 1] for m in REF.finditer(r)]
            if not any(quote_exists(root, m[1], int(m[2]), quote) for m in anchors):
                return False
    return True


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


def test_evidence_card_example_passes_and_one_shared_citation_fails(repo):
    rows = [EXAMPLE_ROW.match(r) for r in EVIDENCE_CARD.read_text().splitlines()]
    rows = [m for m in rows if m]
    assert len(rows) >= 2 and len({m[1] for m in rows}) == 1
    path, numbers = rows[0][1], [int(m[2]) for m in rows]
    assert min(b - a for a, b in itertools.pairwise(numbers)) > WINDOW
    source = ["// filler"] * max(numbers)
    for m in rows:
        source[int(m[2]) - 1] = f"        {m[3]}"
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text("\n".join(source) + "\n")
    example = "\n".join(m[0].strip() for m in rows)
    assert post_quotes_check(repo, example)
    shared = f"{path}:{numbers[0]} " + " ".join(f"`{m[3]}`" for m in rows)
    assert not post_quotes_check(repo, shared)
