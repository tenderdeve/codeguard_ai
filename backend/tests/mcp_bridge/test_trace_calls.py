"""trace_calls: ordered call trace of a Solidity function in the audit MCP bridge."""

from __future__ import annotations

import pytest

from mcp_bridge import server

BASE = """pragma solidity ^0.8.0;
contract Token {
    uint256 internal supply;
    function _mint(address to, uint256 v) internal {
        _update(address(0), to, v);
    }
    function _update(address from, address to, uint256 v) internal virtual {
        supply += v;
    }
}
"""

VAULT = """pragma solidity ^0.8.0;
import {Token} from "./Token.sol";
contract Vault is Token {
    uint256 public fees;
    // _settle() in a comment is not a call
    function deposit(uint256 v) external {
        _accrue();
        _mint(msg.sender, v);
        fees = 0;
    }
    function _accrue() internal {
        fees += 1;
    }
    function _update(address from, address to, uint256 v) internal override {
        _notify();
        super._update(from, to, v);
    }
    function _notify() internal {}
}
"""

OTHER = """pragma solidity ^0.8.0;
contract Unrelated {
    function _accrue() internal { revert(); }
}
"""


@pytest.fixture(autouse=True)
def repo(tmp_path, monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.delenv("AUDIT_MCP_EXCLUDE", raising=False)
    server._SOURCES.clear()
    (tmp_path / "src").mkdir()
    (tmp_path / "src" / "Token.sol").write_text(BASE)
    (tmp_path / "src" / "Vault.sol").write_text(VAULT)
    (tmp_path / "other").mkdir()
    (tmp_path / "other" / "Unrelated.sol").write_text(OTHER)
    return tmp_path


def _trace(**kw):
    return server.tool_trace_calls({"path": "src/Vault.sol", "function": "deposit", **kw})


def test_calls_are_listed_in_order_with_internal_callees_expanded():
    out = _trace()
    assert out.index("_accrue();") < out.index("_mint(msg.sender") < out.index("fees = 0;")
    assert "-> _accrue  (src/Vault.sol:" in out
    assert "_settle" not in out


def test_base_call_dispatches_to_the_override():
    out = _trace(depth=3)
    mint = out.index("-> _mint  (src/Token.sol:")
    override = out.index("-> _update  (src/Vault.sol:", mint)
    parent = out.index("-> _update  (src/Token.sol:", override)
    assert out.index("_notify();", override) < parent


def test_callees_outside_the_import_closure_are_ignored():
    assert "Unrelated" not in _trace(depth=3)


def test_depth_zero_lists_only_the_function():
    assert "->" not in _trace(depth=0)


def test_missing_function_is_an_error():
    with pytest.raises(server.ToolError, match="no function"):
        server.tool_trace_calls({"path": "src/Vault.sol", "function": "nope"})


def test_withheld_file_is_refused(monkeypatch):
    monkeypatch.setenv("AUDIT_MCP_EXCLUDE", "src/")
    with pytest.raises(server.ToolError, match="withheld"):
        _trace()
