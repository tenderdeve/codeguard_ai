#!/usr/bin/env python3
"""Smoke test for the desk's `hive serve-mcp` endpoint (stdlib only).

Default checks start no run and spawn no agent. `--live` starts one desk-review
run on a toy target and cancels it right away; that spawns Claude Code seats.

    HIVE_SERVE_TOKEN=... python3 desk/smoke_hive_mcp.py [--url URL]
    python3 desk/smoke_hive_mcp.py --env-file ~/Work/.codeguard-desk.env
    python3 desk/smoke_hive_mcp.py --env-file ... --live --workspace ~/Work/hive-targets/toy
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

PLAYBOOK = "desk-review"
EXPECTED_TOOLS = {
    "playbook_list",
    "playbook_validate",
    "run_start",
    "run_status",
    "run_events",
    "run_result",
    "run_cancel",
}
GUARD_VARS = {"facet": {"math": "x"}}


class Smoke:
    def __init__(self, url: str, token: str) -> None:
        self.url = url
        self.token = token
        self.next_id = 0
        self.failures = 0

    def post(self, payload: dict, token: str | None) -> tuple[int, dict | None]:
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        request = urllib.request.Request(
            self.url, data=json.dumps(payload).encode(), headers=headers, method="POST"
        )
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                body = response.read().decode()
                return response.status, json.loads(body) if body.strip() else None
        except urllib.error.HTTPError as err:
            return err.code, None

    def rpc(self, method: str, params: dict | None = None) -> dict:
        self.next_id += 1
        payload = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            payload["params"] = params
        status, body = self.post(payload, self.token)
        if status != 200 or body is None:
            raise RuntimeError(f"{method}: HTTP {status}")
        if "error" in body:
            raise RuntimeError(f"{method}: {body['error']}")
        return body["result"]

    def tool(self, name: str, arguments: dict | None = None) -> tuple[bool, str]:
        result = self.rpc("tools/call", {"name": name, "arguments": arguments or {}})
        text = "".join(c.get("text", "") for c in result.get("content", []))
        return bool(result.get("isError")), text

    def check(self, label: str, ok: bool, detail: str = "") -> None:
        print(f"{'PASS' if ok else 'FAIL'}  {label}" + (f"  ({detail})" if detail else ""))
        if not ok:
            self.failures += 1


def initialize_params() -> dict:
    return {
        "protocolVersion": "2025-03-26",
        "capabilities": {},
        "clientInfo": {"name": "desk-smoke", "version": "1"},
    }


def offline_checks(smoke: Smoke) -> None:
    init = {"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": initialize_params()}
    status, _ = smoke.post(init, None)
    smoke.check("no bearer -> 401", status == 401, f"HTTP {status}")
    status, _ = smoke.post(init, "wrong-token-" + "x" * 16)
    smoke.check("wrong bearer -> 401", status == 401, f"HTTP {status}")

    info = smoke.rpc("initialize", initialize_params())
    name = info.get("serverInfo", {}).get("name")
    smoke.check("initialize", name == "hive", f"server {name!r}")

    names = {t["name"] for t in smoke.rpc("tools/list").get("tools", [])}
    smoke.check("tools/list = 7 hive tools", names == EXPECTED_TOOLS, ", ".join(sorted(names)))

    err, text = smoke.tool("playbook_list")
    listed = [] if err else json.loads(text)
    entry = next((p for p in listed if p.get("name") == PLAYBOOK), None)
    smoke.check(
        f"playbook_list shows {PLAYBOOK} valid",
        entry is not None and entry.get("valid") is True,
        "missing" if entry is None else f"valid={entry.get('valid')}",
    )

    err, text = smoke.tool("playbook_validate", {"playbook": PLAYBOOK})
    report = {} if err else json.loads(text)
    smoke.check(
        f"playbook_validate {PLAYBOOK} ok",
        report.get("ok") is True,
        "; ".join(report.get("errors", [])),
    )

    err, text = smoke.tool("playbook_validate", {"playbook": PLAYBOOK, "vars": GUARD_VARS})
    errors = [text] if err else json.loads(text).get("errors", [])
    smoke.check(
        "client var outside [serve] client_vars refused",
        any("client_vars" in e for e in errors),
        "; ".join(errors)[:160],
    )

    for label, workspace, needle in (
        ("workspace outside the root refused", "/usr", "outside"),
        ("workspace with '..' refused", "../targets", ".."),
    ):
        err, text = smoke.tool(
            "run_start", {"playbook": PLAYBOOK, "workspace": workspace, "vars": GUARD_VARS}
        )
        smoke.check(label, err and needle in text and "run_id" not in text, text.strip()[:160])


def live_check(smoke: Smoke, workspace: str) -> None:
    brief = "Security-review the contracts in this workspace. Smoke test: this run is cancelled."
    err, text = smoke.tool(
        "run_start", {"playbook": PLAYBOOK, "workspace": workspace, "brief": brief}
    )
    smoke.check("live run_start", not err, text.strip()[:200])
    if err:
        return
    run_id = json.loads(text)["run_id"]
    err, text = smoke.tool("run_status", {"run_id": run_id})
    smoke.check("live run_status", not err, text.strip().replace("\n", " ")[:200])
    err, text = smoke.tool("run_cancel", {"run_id": run_id})
    smoke.check("live run_cancel", not err, text.strip().replace("\n", " ")[:200])
    print(f"run_id {run_id}: check run_status until it stops (interrupted)")


def token_from_env_file(path: Path) -> str:
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if line.startswith("export "):
            line = line[len("export ") :].strip()
        key, sep, value = line.partition("=")
        if sep and key.strip() == "HIVE_SERVE_TOKEN":
            return value.strip().strip("'\"")
    return ""


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", default="http://127.0.0.1:8930/mcp")
    parser.add_argument("--env-file", type=Path, help="read HIVE_SERVE_TOKEN from this file")
    parser.add_argument("--live", action="store_true", help="start and cancel one real run")
    parser.add_argument("--workspace", help="toy target for --live (absolute, under the root)")
    args = parser.parse_args()

    token = token_from_env_file(args.env_file) if args.env_file else ""
    token = token or os.environ.get("HIVE_SERVE_TOKEN", "")
    if len(token) < 16:
        print("HIVE_SERVE_TOKEN missing or shorter than 16 characters", file=sys.stderr)
        return 2
    if args.live and not args.workspace:
        print("--live needs --workspace", file=sys.stderr)
        return 2

    smoke = Smoke(args.url, token)
    try:
        offline_checks(smoke)
        if args.live:
            live_check(smoke, args.workspace)
    except (RuntimeError, urllib.error.URLError, json.JSONDecodeError) as err:
        smoke.check("server reachable and well-formed", False, str(err)[:200])
    print("OK" if smoke.failures == 0 else f"{smoke.failures} check(s) failed")
    return 0 if smoke.failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
