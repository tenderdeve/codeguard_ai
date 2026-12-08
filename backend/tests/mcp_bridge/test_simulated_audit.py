"""The scripted audit proves the real bug, rejects the false claim and writes a report."""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from mcp_bridge import server

SCRIPT = Path(__file__).resolve().parents[3] / "desk" / "simulate_audit.py"


@pytest.mark.skipif(
    not shutil.which("forge") or server._find_chrome() is None, reason="needs Foundry and Chrome"
)
def test_simulated_audit_end_to_end(tmp_path):
    run = subprocess.run(
        [sys.executable, str(SCRIPT), "--out", str(tmp_path)],
        capture_output=True,
        text=True,
        timeout=120,
    )
    assert run.returncode == 0, run.stdout + run.stderr
    assert "PASS  Anyone can empty the lending pool" in run.stdout
    assert "FAIL  The patched pool can be emptied" in run.stdout
    assert (tmp_path / "simulated-audit.pdf").stat().st_size > 0
