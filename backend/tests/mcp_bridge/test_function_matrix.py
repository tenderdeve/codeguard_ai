"""function_matrix: per-function comparison table in the audit MCP bridge."""

from __future__ import annotations

import pytest

from mcp_bridge import server

BASE = """pragma solidity ^0.8.0;
abstract contract Base {
    uint256 public total;
    address[] internal members;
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
contract Pool is Base {
    address public owner;
    uint256 public limit;
    address public keeper;
    modifier onlyOwner() { require(msg.sender == owner); _; }
    // function ghost() external { total = 1; }
    function _hook(uint256 v) internal override {
        total += v;
    }
    function _current() internal view returns (uint256) {
        return total;
    }
    function join(uint256 v) external {
        _sync();
        total += v + _current();
        members.push(msg.sender);
    }
    function add(uint256 v) external {
        total += v;
    }
    function setLimit(uint256 newLimit) external onlyOwner {
        if (newLimit > 1e18) revert();
        limit = newLimit;
    }
    function setKeeper(address k) external onlyOwner {
        keeper = k;
    }
    function claimKeeper() external {
        keeper = msg.sender;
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


def test_inherited_row_resolves_the_hook_override():
    out = _matrix()
    assert "best effort, regex; confirm with read_file" in out
    assert "- enter(uint256) external | src/Base.sol:7 (inherited from Base)" in out
    row = out.split("- enter(uint256)", 1)[1].split("\n- ", 1)[0]
    assert "total += via _hook" in row
    assert "calls: _sync, _hook" in row


def test_sibling_internal_call_gap():
    out = _matrix()
    assert "add(uint256) lacks call _sync  [other writers: total 2/2]" in out
    assert "calls: _sync, _current" in out
    assert "lacks call _current" not in out


def test_sibling_modifier_gap():
    out = _matrix()
    assert "claimKeeper() lacks modifier onlyOwner  [other writers: keeper 3/3]" in out
    assert "setKeeper(address) lacks modifier" not in out


def test_one_way_state():
    out = _matrix()
    assert "members: increased only (push)" in out
    assert "total: increased only (+=)" in out


def test_unbounded_setter_flags_unguarded_parameter_only():
    out = _matrix().split("UNBOUNDED SETTERS", 1)[1].split("ROWS:", 1)[0]
    assert "setKeeper(address): keeper = k" in out
    assert "setLimit" not in out


def test_view_pure_and_comments_are_excluded():
    out = _matrix()
    assert "peek(" not in out
    assert "calc(" not in out
    assert "ghost" not in out


def test_overloads_are_separate_rows():
    out = _matrix()
    assert "- rotate(address) external" in out
    assert "- rotate(address,uint256) external" in out
    assert "guards: n > 0" in out.split("- rotate(address,uint256)", 1)[1].split("\n- ", 1)[0]


def test_withheld_file_is_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "src/")
    with pytest.raises(server.ToolError, match="withheld"):
        _matrix()


def test_truncation_hint(monkeypatch):
    monkeypatch.setattr(server, "MAX_OUTPUT_CHARS", 200)
    out = _matrix()
    assert out.endswith("[matrix truncated: call function_matrix on a file with one contract]")


def test_tool_is_listed_after_the_checklist():
    names = [t["name"] for t in server.dispatch("tools/list", {})["tools"]]
    assert names[0] == "audit_checklist"
    assert names.index("function_matrix") == names.index("trace_calls") + 1
