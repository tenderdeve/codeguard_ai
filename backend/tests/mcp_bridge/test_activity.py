import json

import pytest
from mcp_bridge import activity, server


@pytest.fixture
def log(tmp_path, monkeypatch):
    path = tmp_path / "activity.jsonl"
    root = tmp_path / "vault"
    root.mkdir()
    monkeypatch.setenv("AUDIT_MCP_ACTIVITY", str(path))
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(root))
    return lambda: [json.loads(line) for line in path.read_text().splitlines()]


def call(name, **arguments):
    return server.dispatch("tools/call", {"name": name, "arguments": arguments})


def test_a_call_is_recorded_when_it_starts_and_when_it_ends(log, monkeypatch):
    monkeypatch.setitem(server._HANDLERS, "read_file", lambda args: "contract Vault {}")
    call("read_file", path="src/Vault.sol")
    start, end = log()
    assert (start["status"], end["status"]) == ("started", "done")
    assert start["call"] == end["call"]
    assert start["target"] == "vault"
    assert start["args"] == {"path": "src/Vault.sol"}
    assert "contract Vault" not in json.dumps(end)


@pytest.mark.parametrize("passed", [True, False])
def test_a_proof_keeps_its_real_result(log, monkeypatch, passed):
    text = (
        "proof_file: test/generated/Drain.t.sol\n"
        f"test_passed: {str(passed).lower()}\n"
        "tests_executed: true\n"
        "rerun_command: forge test\n\nexit_code: 0\ntest_passed: true"
    )
    monkeypatch.setitem(server._HANDLERS, "create_proof_of_code_and_test", lambda args: text)
    call("create_proof_of_code_and_test", proof_code="contract T {}", filename="Drain.t.sol")
    start, end = log()
    assert start["args"]["proof_code"] == "contract T {}"
    assert end["result"]["passed"] is passed
    assert end["result"]["proof_file"] == "test/generated/Drain.t.sol"


def test_a_review_keeps_the_ruling_and_the_reason(log, monkeypatch):
    text = (
        "independent_review_of: Drain\nproof_passed: true (source=bridge_reran)\n"
        "final_disposition: PROVEN_SEVERITY_HELD\nadjudication: held\n\n"
        '{"verdict": "CONFIRMED", "reasoning": "The proof moves real funds."}'
    )
    monkeypatch.setitem(server._HANDLERS, "verify_finding", lambda args: text)
    call("verify_finding", finding_title="Drain", finding_description="x", severity="critical")
    assert log()[1]["result"] == {
        "proof_passed": True,
        "disposition": "PROVEN_SEVERITY_HELD",
        "reasoning": "The proof moves real funds.",
    }


def test_a_failed_call_is_recorded_as_an_error(log):
    result = call("read_file")
    assert result["isError"] is True
    assert log()[1]["status"] == "error"


def test_nothing_is_written_without_a_log_path(tmp_path, monkeypatch):
    monkeypatch.delenv("AUDIT_MCP_ACTIVITY", raising=False)
    activity.finished(activity.started("forge_build", {}), "forge_build", "ok", False)
    assert list(tmp_path.iterdir()) == []
