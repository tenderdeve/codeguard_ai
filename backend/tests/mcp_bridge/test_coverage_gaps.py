"""list_functions and coverage_gaps: the in-scope inventory and what trace_calls reached."""

from __future__ import annotations

import pytest

from mcp_bridge import server

BASE = """pragma solidity ^0.8.0;
abstract contract Base {
    uint256 public total;
    function enter(uint256 v) external { total += v; }
}
"""

VAULT = """pragma solidity ^0.8.0;
import {Base} from "./Base.sol";
interface IToken { function transfer(address to, uint256 v) external returns (bool); }
contract Vault is Base {
    address public owner;
    IToken public token;
    modifier onlyOwner() { require(msg.sender == owner); _; }
    function pay(address to, uint256 v) external payable {
        token.transfer(to, v);
    }
    function setOwner(address o) external onlyOwner { owner = o; }
    function peek() external view returns (uint256) { return total; }
}
"""

OTHER = """pragma solidity ^0.8.0;
contract Elsewhere { uint256 x; function poke() external { x = 1; } }
"""


@pytest.fixture(autouse=True)
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.setenv("AUDIT_MCP_SCOPE", "src/")
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    server._SOURCES.clear()
    server._INVENTORY.clear()
    server._VISITED.clear()
    for rel, text in {"src/Base.sol": BASE, "src/Vault.sol": VAULT, "other/Elsewhere.sol": OTHER,
                      "src/mocks/Mock.sol": OTHER}.items():
        (tmp_path / rel).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / rel).write_text(text)
    return tmp_path


def test_inventory_lists_scope_once_with_features():
    out = server.tool_list_functions({})
    assert out.splitlines()[0].startswith("3 in-scope")
    assert "- Base.enter(uint256) src/Base.sol:4 [writes]" in out
    assert "- Vault.pay(address,uint256) src/Vault.sol:8 [transfers,external,payable]" in out
    assert "- Vault.setOwner(address) src/Vault.sol:11 [writes,access]" in out
    assert "peek" not in out and "poke" not in out


def test_scope_excludes_with_a_bang(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_SCOPE", "src/,!src/Base.sol")
    out = server.tool_list_functions({})
    assert "Base.enter" not in out and "Vault.enter(uint256) src/Base.sol:4" in out


def test_gaps_shrink_as_functions_are_traced():
    assert server.tool_coverage_gaps({}).startswith("traced 0 of 3 in-scope functions; 3 not")
    server.tool_trace_calls({"path": "src/Vault.sol", "function": "setOwner"})
    server.tool_trace_calls({"path": "src/Base.sol", "function": "enter"})
    server.tool_read_file({"path": "src/Vault.sol"})
    out = server.tool_coverage_gaps({})
    assert out.splitlines() == [
        "traced 2 of 3 in-scope functions; 1 not yet traced:",
        "- Vault.pay(address,uint256) src/Vault.sol:8",
    ]
    server.tool_trace_calls({"path": "src/Vault.sol", "function": "pay"})
    assert server.tool_coverage_gaps({}) == "traced 3 of 3 in-scope functions; none left."


def test_failed_trace_is_not_a_visit():
    with pytest.raises(server.ToolError):
        server.tool_trace_calls({"path": "src/Vault.sol", "function": "missing"})
    assert not server._VISITED


def test_tools_are_registered():
    names = {t["name"] for t in server._TOOL_MANIFEST}
    assert {"list_functions", "coverage_gaps"} <= names
