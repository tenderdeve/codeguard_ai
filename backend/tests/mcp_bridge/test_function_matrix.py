"""function_matrix: per-function comparison table in the audit MCP bridge."""

from __future__ import annotations

import pytest

from mcp_bridge import function_matrix, server

BASE = """pragma solidity ^0.8.0;
abstract contract Base {
    uint256 public total;
    function _sync() internal virtual {}
    function _hook(uint256 v) internal virtual {}
    function enter(uint256 v) external {
        _sync();
        _hook(v);
    }
}
"""

POOL = """pragma solidity ^0.8.0;
import {Base} from "./Base.sol";
library Lib {
    function bump(uint256 a) internal pure returns (uint256) { return a + 1; }
}
interface IThing { function ping() external; }
contract Pool is Base {
    using Lib for uint256;
    struct Config { uint256 x; uint256 y; }
    Config public cfg;
    address public owner;
    address public keeper;
    uint256 public limit;
    uint256 public threshold;
    modifier onlyOwner() { require(msg.sender == owner); _; }
    modifier initializer() { _; }
    // function ghost() external { total = 1; }
    function initialize(address o) external initializer {
        owner = o;
        keeper = o;
    }
    function _hook(uint256 v) internal override {
        total += v;
    }
    function _current() internal view returns (uint256) {
        return total;
    }
    function join(uint256 v) external {
        _sync();
        total += v.bump() + _current();
        Base._sync();
        IThing(owner).ping();
    }
    function add(uint256 v) external {
        total += v;
    }
    function setLimit(uint256 newLimit) external onlyOwner {
        if (newLimit > 1e18) revert();
        limit = newLimit;
    }
    function bumpLimit() external {
        limit++;
    }
    function setA(uint256 a) external { require(a > 0); threshold = a; }
    function setB(uint256 _b) external { require(_b > 0); threshold = _b; }
    function setC(uint256 c) external { threshold = c; }
    function setX1() external onlyOwner { cfg.x = 1; }
    function setX2() external onlyOwner { cfg.x = 2; }
    function setY() external { cfg.y = 3; }
    function claimKeeper() external {
        keeper = msg.sender;
    }
    function setKeeper(address k) external onlyOwner {
        keeper = k;
    }
    function rotate(address k) external onlyOwner {
        keeper = k;
    }
    function rotate(address k, uint256 n) external onlyOwner {
        require(n > 0);
        keeper = k;
    }
    function peek() external view returns (uint256) {
        return total;
    }
    function calc(uint256 a) public pure returns (uint256) {
        return a + 1;
    }
}
"""


@pytest.fixture(autouse=True)
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    server._SOURCES.clear()
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Base.sol").write_text(BASE)
    (tmp_path / "src" / "Pool.sol").write_text(POOL)
    return tmp_path


def _matrix() -> str:
    return server.tool_function_matrix({"path": "src/Pool.sol"})


def _row(out: str, label: str) -> str:
    return out.split(f"- {label}", 1)[1].split("\n- ", 1)[0]


def test_inherited_row_resolves_the_hook_override():
    out = _matrix()
    assert "best effort, regex; confirm with read_file" in out
    assert "- enter(uint256) external | src/Base.sol:6 (inherited from Base)" in out
    row = _row(out, "enter(uint256)")
    assert "total += via _hook" in row
    assert "calls: _sync, _hook" in row


def test_rows_carry_guards_and_no_gap_section():
    out = _matrix()
    assert "GUARD GAPS" not in out and "lacks" not in out
    assert "- setLimit(uint256) external | mods: onlyOwner | src/Pool.sol:" in out
    assert "guards: revert if newLimit > 1e18" in _row(out, "setLimit(uint256)")
    assert "guards: a > 0" in _row(out, "setA(uint256)")


def test_rows_are_one_per_state_changing_function():
    rows = function_matrix.rows(server._solidity_sources, "src/Pool.sol")
    assert list(rows) == ["Pool"]
    labels = [function_matrix.label(r.fn) for r in rows["Pool"]]
    assert len(labels) == len(set(labels)) == 15
    assert "enter(uint256)" in labels and "initialize(address)" not in labels


def test_writes_are_keyed_by_field_path():
    out = _matrix()
    assert "writes: cfg.y =" in _row(out, "setY()")


def test_initializers_view_pure_and_comments_are_excluded():
    out = _matrix()
    for name in ("initialize(", "peek(", "calc(", "ghost"):
        assert name not in out


def test_external_calls_skip_library_and_base_calls():
    assert "external: (...).ping" in _row(_matrix(), "join(uint256)")


def test_overloads_are_separate_rows():
    out = _matrix()
    assert "- rotate(address) external" in out
    assert "guards: n > 0" in _row(out, "rotate(address,uint256)")


def test_withheld_file_is_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "src/")
    with pytest.raises(server.ToolError, match="withheld"):
        _matrix()


def test_truncation_hint(monkeypatch):
    monkeypatch.setattr(server, "MAX_OUTPUT_CHARS", 200)
    assert _matrix().endswith(
        "[matrix truncated: call function_matrix on a file with one contract]"
    )
