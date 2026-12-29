"""Forge verdict parsing and the forge sandbox check in the audit MCP bridge."""

from __future__ import annotations

import pytest

from mcp_bridge import server

OK_10 = (
    "exit_code: 0\n\nRan 10 tests for test/auditagent/proof-of-code/P.sol:P\n"
    "[PASS] test_a() (gas: 1)\n"
    "Suite result: ok. 10 passed; 0 failed; 0 skipped; finished in 1ms\n"
)


def test_ten_tests_is_not_zero_tests():
    assert server._evaluate_forge_output(OK_10) == (True, True)


def test_zero_tests_still_inconclusive():
    out = "exit_code: 0\n\nRan 0 tests for test/P.sol:P\nSuite result: ok. 0 passed; 0 failed"
    assert server._evaluate_forge_output(out) == (False, False)


def test_long_trace_keeps_the_verdict(monkeypatch, tmp_path):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    trace = "  ├─ [123] Vault::deposit()\n" * 3000
    script = tmp_path / "fake-forge"
    script.write_text(
        "#!/bin/sh\n"
        "if [ \"$1\" = config ]; then echo '{\"ffi\": false}'; exit 0; fi\n"
        "echo 'Ran 1 test for test/P.sol:P'\n"
        f"cat <<'EOF'\n{trace}EOF\n"
        "echo 'Suite result: ok. 1 passed; 0 failed; 0 skipped'\n"
    )
    script.chmod(0o755)
    monkeypatch.setattr(server.shutil, "which", lambda b: str(script) if b == "forge" else None)
    out = server._run(["forge", "test"])
    assert "Suite result: ok. 1 passed" in out
    assert "chars truncated" in out
    assert server._evaluate_forge_output(out) == (True, True)


@pytest.mark.parametrize("n", [20, 30, 100])
def test_multiples_of_ten(n):
    out = OK_10.replace("10", str(n))
    assert server._evaluate_forge_output(out)[0] is True


def _fake_forge_config(monkeypatch, tmp_path, config: str):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    script = tmp_path / "fake-forge"
    script.write_text(
        "#!/bin/sh\n"
        f"if [ \"$1\" = config ]; then echo '{config}'; exit 0; fi\n"
        "echo 'Suite result: ok. 1 passed'\n"
    )
    script.chmod(0o755)
    monkeypatch.setattr(server.shutil, "which", lambda b: str(script) if b == "forge" else None)


def test_ffi_project_is_refused(monkeypatch, tmp_path):
    _fake_forge_config(monkeypatch, tmp_path, '{"ffi": true, "fs_permissions": []}')
    with pytest.raises(server.ToolError, match="ffi"):
        server._run(["forge", "test"])


def test_fs_permission_outside_repo_is_refused(monkeypatch, tmp_path):
    _fake_forge_config(
        monkeypatch, tmp_path, '{"ffi": false, "fs_permissions": [{"access": "read", "path": "../"}]}'
    )
    with pytest.raises(server.ToolError, match="outside the repo"):
        server._run(["forge", "test"])


def test_repo_local_permissions_run(monkeypatch, tmp_path):
    _fake_forge_config(
        monkeypatch,
        tmp_path,
        '{"ffi": false, "fs_permissions": [{"access": true, "path": "./"}, {"access": "read", "path": "out"}]}',
    )
    assert "1 passed" in server._run(["forge", "test"])


def test_unreadable_config_is_refused(monkeypatch, tmp_path):
    _fake_forge_config(monkeypatch, tmp_path, "not json")
    with pytest.raises(server.ToolError, match="could not be read"):
        server._run(["forge", "test"])


def test_forge_gets_a_minimal_env(monkeypatch, tmp_path):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    monkeypatch.setenv("AUDIT_PRECEDENT_EXCLUDE", "incident-id")
    monkeypatch.setenv("FOUNDRY_PROFILE", "ci")
    script = tmp_path / "fake-forge"
    script.write_text(
        "#!/bin/sh\n"
        "if [ \"$1\" = config ]; then echo '{\"ffi\": false}'; exit 0; fi\n"
        'echo "excl=${AUDIT_PRECEDENT_EXCLUDE:-none} profile=$FOUNDRY_PROFILE"\n'
    )
    script.chmod(0o755)
    monkeypatch.setattr(server.shutil, "which", lambda b: str(script) if b == "forge" else None)
    out = server._run(["forge", "build"])
    assert "excl=none profile=ci" in out


def test_forge_test_runs_offline_when_sandbox_exec_exists(monkeypatch, tmp_path):
    monkeypatch.setenv("AUDIT_MCP_ROOT", str(tmp_path))
    seen: list[list[str]] = []

    def fake_run(argv, **_kw):
        seen.append(argv)
        out = '{"ffi": false}' if argv[-2:] == ["config", "--json"] else "1 passed"
        return server.subprocess.CompletedProcess(argv, 0, out, "")

    monkeypatch.setattr(server.subprocess, "run", fake_run)
    monkeypatch.setattr(server.shutil, "which", lambda b: f"/bin/{b}")
    server._run(["forge", "test"])
    server._run(["forge", "build"])
    assert seen[1][:3] == ["/bin/sandbox-exec", "-p", server._NO_NETWORK_PROFILE]
    assert seen[3][0] == "/bin/forge"


@pytest.mark.parametrize("allowed", [True, False])
def test_forge_test_uses_a_network_namespace_without_sandbox_exec(monkeypatch, allowed):
    monkeypatch.setattr(server.shutil, "which", lambda b: "/bin/unshare" if b == "unshare" else None)
    monkeypatch.setattr(server, "_can_unshare_network", lambda _path: allowed)
    argv = server._offline(["/bin/forge", "test"])
    prefix = ["/bin/unshare", "--map-root-user", "--net", "--"] if allowed else []
    assert argv == [*prefix, "/bin/forge", "test"]
