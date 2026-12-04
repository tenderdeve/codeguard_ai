"""function_matrix rows: state-changing functions of a contract, without compiling."""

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


def _rows() -> dict[str, function_matrix.Row]:
    found = function_matrix.rows(server._solidity_sources, "src/Pool.sol")
    return {function_matrix.label(r.fn): r for r in found["Pool"]}


def test_inherited_row_resolves_the_hook_override():
    row = _rows()["enter(uint256)"]
    assert (row.fn.contract, row.fn.rel, row.fn.line) == ("Base", "src/Base.sol", 6)
    assert row.writes["total"] == ["+= via _hook"]
    assert row.calls == ["_sync", "_hook"]


def test_rows_carry_modifiers_and_guards():
    rows = _rows()
    assert [m for m, _ in rows["setLimit(uint256)"].fn.modifiers] == ["onlyOwner"]
    assert rows["setLimit(uint256)"].guards == ["revert if newLimit > 1e18"]
    assert rows["setA(uint256)"].guards == ["a > 0"]


def test_rows_are_one_per_state_changing_function():
    found = function_matrix.rows(server._solidity_sources, "src/Pool.sol")
    assert list(found) == ["Pool"]
    labels = [function_matrix.label(r.fn) for r in found["Pool"]]
    assert len(labels) == len(set(labels)) == 15
    assert "enter(uint256)" in labels and "initialize(address)" not in labels


def test_writes_are_keyed_by_field_path():
    assert "cfg.y" in _rows()["setY()"].writes


def test_initializers_view_pure_and_comments_are_excluded():
    names = {label.split("(")[0] for label in _rows()}
    assert not names & {"initialize", "peek", "calc", "ghost"}


def test_external_calls_skip_library_and_base_calls():
    assert _rows()["join(uint256)"].external == ["(...).ping"]


def test_overloads_are_separate_rows():
    rows = _rows()
    assert "rotate(address)" in rows
    assert rows["rotate(address,uint256)"].guards == ["n > 0"]


def test_withheld_file_has_no_rows(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "src/")
    with pytest.raises(LookupError):
        _rows()


def test_features_name_generic_risk_only():
    rows = _rows()
    assert function_matrix.features(rows["setLimit(uint256)"]) == ["writes", "access"]
    assert "external" in function_matrix.features(rows["join(uint256)"])
