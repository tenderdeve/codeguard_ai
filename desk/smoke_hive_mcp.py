"""Smoke test for the desk's `hive serve-mcp` endpoint (stdlib only).

Default checks start no run and spawn no agent. `--live` starts one desk-review
run on a toy target and cancels it right away; that spawns Claude Code seats.

    HIVE_SERVE_TOKEN=... python3 desk/smoke_hive_mcp.py [--url URL]
    HIVE_SERVE_TOKEN=... python3 desk/smoke_hive_mcp.py --live --workspace ~/Work/hive-targets/toy
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request

PLAYBOOK = "desk-review"
TOOLS = {"playbook_list", "playbook_validate", "run_start", "run_status", "run_events"}
TOOLS |= {"run_result", "run_cancel", "run_resume", "run_replay"}


class Smoke:
    def __init__(self, url: str, token: str) -> None:
        self.url, self.token, self.failures = url, token, 0

    def post(self, method: str, params: dict, token: str | None) -> tuple[int, dict]:
        payload = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        request = urllib.request.Request(self.url, json.dumps(payload).encode(), headers)
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.status, json.loads(response.read() or b"{}")
        except urllib.error.HTTPError as err:
            return err.code, {}

    def rpc(self, method: str, params: dict) -> dict:
        status, body = self.post(method, params, self.token)
        if status != 200 or "result" not in body:
            raise RuntimeError(f"{method}: HTTP {status} {body.get('error', '')}")
        return body["result"]

    def tool(self, name: str, arguments: dict) -> tuple[bool, str]:
        result = self.rpc("tools/call", {"name": name, "arguments": arguments})
        text = "".join(c.get("text", "") for c in result.get("content", []))
        return bool(result.get("isError")), text

    def check(self, label: str, ok: bool, detail: str = "") -> None:
        print(f"{'PASS' if ok else 'FAIL'}  {label}  {' '.join(detail.split())[:160]}".rstrip())
        self.failures += not ok


def offline_checks(smoke: Smoke) -> None:
    status, _ = smoke.post("tools/list", {}, None)
    smoke.check("no bearer -> 401", status == 401, f"HTTP {status}")

    names = {t["name"] for t in smoke.rpc("tools/list", {}).get("tools", [])}
    smoke.check(f"tools/list = {len(TOOLS)} hive tools", names == TOOLS, ", ".join(sorted(names)))

    _, text = smoke.tool("playbook_list", {})
    entry = next((p for p in json.loads(text) if p.get("name") == PLAYBOOK), {})
    smoke.check(f"playbook_list shows {PLAYBOOK} valid", entry.get("valid") is True)

    _, text = smoke.tool("playbook_validate", {"playbook": PLAYBOOK})
    smoke.check(f"playbook_validate {PLAYBOOK} ok", json.loads(text).get("ok") is True, text)

    refused = {"playbook": PLAYBOOK, "vars": {"facet": {"math": "x"}}}
    _, text = smoke.tool("playbook_validate", refused)
    smoke.check("client var outside [serve] client_vars refused", "client_vars" in text, text)


def live_check(smoke: Smoke, workspace: str) -> None:
    brief = "Security-review the contracts in this workspace. Smoke test: this run is cancelled."
    err, text = smoke.tool(
        "run_start", {"playbook": PLAYBOOK, "workspace": workspace, "brief": brief}
    )
    smoke.check("live run_start", not err, text)
    if not err:
        run_id = json.loads(text)["run_id"]
        err, text = smoke.tool("run_cancel", {"run_id": run_id})
        smoke.check(f"live run_cancel {run_id}", not err, text)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", default="http://127.0.0.1:8930/mcp")
    parser.add_argument("--live", action="store_true", help="start and cancel one real run")
    parser.add_argument("--workspace", help="toy target for --live, under the workspace root")
    args = parser.parse_args()

    token = os.environ.get("HIVE_SERVE_TOKEN", "")
    if len(token) < 16 or (args.live and not args.workspace):
        parser.error("needs HIVE_SERVE_TOKEN (16+ chars); --live needs --workspace")

    smoke = Smoke(args.url, token)
    try:
        offline_checks(smoke)
        if args.live:
            live_check(smoke, args.workspace)
    except (RuntimeError, urllib.error.URLError, json.JSONDecodeError) as err:
        smoke.check("server reachable and well-formed", False, str(err))
    print("OK" if smoke.failures == 0 else f"{smoke.failures} check(s) failed")
    return 0 if smoke.failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
