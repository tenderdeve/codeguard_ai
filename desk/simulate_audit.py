"""Simulated audit: a scripted auditor drives the real Codeguard tools end to end.

Starts the MCP bridge on a temporary copy of `landing/example`, then reads the
code, builds it, proves one real bug, fails to prove one false claim, and writes
the PDF report. The findings are scripted, so this checks the tools, not how
well the agents find bugs. No AI is used unless `--review` is given.

    python3 desk/simulate_audit.py [--out DIR] [--review]
"""

from __future__ import annotations

import argparse
import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
EXAMPLE = REPO / "landing" / "example"

HEADER = """// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Token, Vault, Lending, LendingFixed} from "../../../src/Lending.sol";
"""

PROOF = """
contract %(name)s {
    function test_poolIsEmptied() public {
        Token token = new Token();
        Vault vault = new Vault(token);
        Lending pool = new %(pool)s(token, vault);
        token.mint(address(pool), 1_000_000e18);
        token.mint(address(this), 2_000e18);
        token.transfer(address(vault), 1);
        vault.deposit(1);
        token.transfer(address(vault), 2_000e18 - 1);
        vault.transferShares(address(pool), 1);
        pool.borrow(1, 1_000_000e18);
        require(token.balanceOf(address(pool)) == 0, "pool still has money");
        require(token.balanceOf(address(this)) == 1_000_000e18, "attacker did not profit");
    }
}
"""

CLAIMS = [
    {
        "title": "Anyone can empty the lending pool",
        "contract": "Lending",
        "detail": "`rate()` divides 1e36 by the share price. Donating to the vault pushes the "
        "price above 1e36, the rate rounds down to zero, and any loan looks fully covered.",
    },
    {
        "title": "The patched pool can be emptied the same way",
        "contract": "LendingFixed",
        "detail": "Same attack against the version that refuses a zero rate.",
    },
]


class Bridge:
    def __init__(self, target: Path) -> None:
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        self.url, self.token = f"http://127.0.0.1:{port}/mcp", secrets.token_urlsafe(32)
        env = os.environ | {
            "AUDIT_MCP_ROOT": str(target),
            "AUDIT_MCP_PORT": str(port),
            "AUDIT_MCP_HOST": "127.0.0.1",
            "AUDIT_MCP_BEARER": self.token,
            "PYTHONPATH": str(REPO / "backend"),
        }
        self.process = subprocess.Popen(
            [sys.executable, "-m", "mcp_bridge.server"],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def rpc(self, method: str, params: dict) -> dict:
        request = urllib.request.Request(
            self.url,
            json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode(),
            {"Content-Type": "application/json", "Authorization": f"Bearer {self.token}"},
        )
        with urllib.request.urlopen(request, timeout=600) as response:
            return json.loads(response.read())["result"]

    def wait(self) -> None:
        for _ in range(50):
            if self.process.poll() is not None:
                break
            try:
                self.rpc("initialize", {})
                return
            except urllib.error.URLError:
                time.sleep(0.1)
        raise SystemExit("the MCP bridge did not start")

    def tool(self, name: str, **arguments: str) -> str:
        result = self.rpc("tools/call", {"name": name, "arguments": arguments})
        text = "".join(part.get("text", "") for part in result["content"])
        if result.get("isError"):
            raise SystemExit(f"{name} failed: {text}")
        return text


def line(text: str, key: str) -> str:
    return next(row for row in text.splitlines() if row.startswith(f"{key}: ")).split(": ", 1)[1]


def step(label: str, detail: str) -> None:
    print(f"{label:<9} {detail}", flush=True)


def audit(bridge: Bridge, review: bool) -> tuple[list[tuple[dict, bool]], str]:
    contracts = bridge.tool("list_contracts")
    step("scope", "src/Lending.sol" if "src/Lending.sol" in contracts else contracts)
    source = bridge.tool("read_file", path="src/Lending.sol")
    step("read", f"src/Lending.sol, {len(source.splitlines())} lines")
    build = bridge.tool("forge_build")
    if not build.startswith("exit_code: 0"):
        raise SystemExit(build)
    step("build", "ok")

    results = []
    for number, claim in enumerate(CLAIMS, 1):
        name = f"Proof{number}"
        code = HEADER + PROOF % {"name": name, "pool": claim["contract"]}
        output = bridge.tool(
            "create_proof_of_code_and_test", proof_code=code, filename=f"{name}.sol"
        )
        proven = line(output, "test_passed") == "true"
        if not proven and "[FAIL" not in output:
            raise SystemExit(output)
        step("proof", f"{'PASS' if proven else 'FAIL'}  {claim['title']}")
        results.append((claim, proven))
        if review and proven:
            verdict = bridge.tool(
                "verify_finding",
                finding_title=claim["title"],
                finding_description=claim["detail"],
                severity="Critical",
                proof_file=line(output, "proof_file"),
            )
            step("review", line(verdict, "final_disposition"))

    sections = ["# Simulated audit of Lending.sol"]
    for number, (claim, proven) in enumerate(results, 1):
        rating = f"C-{number} — Critical, proven" if proven else f"L-{number} — Lead, unproven"
        sections.append(f"## {rating}: {claim['title']}\n\n{claim['detail']}")
    report = bridge.tool(
        "generate_report",
        report_markdown="\n\n".join(sections),
        title="Lending.sol",
        subtitle="Simulated audit with scripted findings",
        filename="simulated-audit.pdf",
    )
    return results, line(report, "absolute_path")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, default=REPO / "simulated-audit")
    parser.add_argument("--review", action="store_true", help="add the Claude reviewer (uses AI)")
    args = parser.parse_args()

    with tempfile.TemporaryDirectory(prefix="codeguard-sim-") as tmp:
        target = Path(tmp) / "target"
        shutil.copytree(EXAMPLE, target, ignore=shutil.ignore_patterns("test", "out", "cache"))
        bridge = Bridge(target)
        try:
            bridge.wait()
            results, pdf = audit(bridge, args.review)
        finally:
            bridge.process.terminate()
            bridge.process.wait(timeout=10)
        args.out.mkdir(parents=True, exist_ok=True)
        saved = shutil.copy(pdf, args.out)
    step("report", str(saved))

    ok = [proven for _, proven in results] == [True, False]
    print("simulation passed" if ok else "simulation FAILED: a proof did not rule as expected")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
