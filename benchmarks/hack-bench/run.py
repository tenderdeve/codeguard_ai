#!/usr/bin/env python3
"""Blind benchmark runner for the CodeGuard audit desk.

    run.py preflight <incident.toml> --target <repo>          # checks only
    run.py dispatch  <incident.toml> --target <repo> [--dry-run]
    run.py nudge     <run-dir> "<operator text>"               # logged, counted
    run.py collect   <run-dir>                                 # report+proofs+forge+grade

Environment (same as the desk): AUDIT_MCP_BEARER, PRECEDENT_SERVICE_SECRET,
optional BRIDGE_URL (default http://127.0.0.1:8900/mcp), PRECEDENT_SERVICE_URL,
DESK_URL (default http://127.0.0.1:$(cat ~/Work/.desk-port)), DESK_COMPANY.

`dispatch` refuses to start unless every preflight check passes, so a run is
blind by construction: the bridge withholds the answer key, the precedent
corpus withholds the target incident, the target is at the graded commit, and
the task text names none of the graded files or functions.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import shutil
import subprocess
import sys
import tomllib
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
RUNS = HERE / "runs"


def _http(
    method: str, url: str, body: dict | None = None, headers: dict | None = None, timeout: int = 60
):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(
        url,
        data=data,
        method=method,
        headers={"Content-Type": "application/json", **(headers or {})},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:  # noqa: S310 - loopback services
        raw = resp.read()
    return json.loads(raw) if raw else None


def bridge_call(tool: str, arguments: dict) -> tuple[bool, str]:
    url = os.environ.get("BRIDGE_URL", "http://127.0.0.1:8900/mcp")
    bearer = os.environ.get("AUDIT_MCP_BEARER", "")
    body = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    }
    result = _http("POST", url, body, {"Authorization": f"Bearer {bearer}"})["result"]
    return bool(result.get("isError")), result["content"][0]["text"]


def desk_url() -> str:
    if os.environ.get("DESK_URL"):
        return os.environ["DESK_URL"].rstrip("/")
    port_file = Path.home() / "Work" / ".desk-port"
    return f"http://127.0.0.1:{port_file.read_text().strip()}" if port_file.exists() else ""


def task_text(incident: dict) -> str:
    t = incident["task"]
    return (
        (HERE / "task-template.md")
        .read_text()
        .format(
            protocol=t["protocol"],
            scope=t["scope"],
            out_of_scope=t["out_of_scope"],
            report_name=f"{incident['id']}-audit.pdf",
        )
        .strip()
    )


# --------------------------------------------------------------------------
# Preflight
# --------------------------------------------------------------------------


def preflight(incident: dict, target: Path) -> list[tuple[str, bool, str]]:
    checks: list[tuple[str, bool, str]] = []
    blind = incident.get("blind", {})

    head = subprocess.run(
        ["git", "-C", str(target), "rev-parse", "HEAD"], capture_output=True, text=True
    ).stdout.strip()
    checks.append(
        (
            "target at graded commit",
            head == incident["commit"],
            f"HEAD {head[:12]} vs {incident['commit'][:12]}",
        )
    )

    try:
        err, listing = bridge_call("list_contracts", {})
        checks.append(
            (
                "bridge reachable, serving target",
                not err and ".sol" in listing,
                listing.splitlines()[0][:80],
            )
        )
    except Exception as exc:  # noqa: BLE001
        checks.append(("bridge reachable, serving target", False, str(exc)))
        return checks

    for pattern in blind.get("path_exclude", []):
        if not pattern.endswith("/"):
            continue
        directory = target / pattern.rstrip("/")
        probe = (
            next((p for p in directory.rglob("*") if p.is_file()), None)
            if directory.is_dir()
            else None
        )
        if probe is None:
            checks.append((f"withheld: {pattern}", True, "not present in target"))
            continue
        rel = probe.relative_to(target).as_posix()
        err, text = bridge_call("read_file", {"path": rel})
        checks.append(
            (
                f"withheld: {pattern}",
                err and "withheld" in text,
                f"read_file {rel} -> {text[:60]!r}",
            )
        )

    secret = os.environ.get("PRECEDENT_SERVICE_SECRET", "")
    service = os.environ.get(
        "PRECEDENT_SERVICE_URL", "http://127.0.0.1:8000/internal/precedents/match"
    )
    for ext_id in blind.get("precedent_exclude", []):
        probe_q = (
            blind.get("precedent_probe")
            or f"{incident['task']['protocol']} exploit: {incident.get('bug_class', '')}"
        )
        try:
            raw = _http(
                "POST",
                service,
                {"hypothesis": probe_q, "top_k": 25, "min_score": 0},
                {"X-Claim-Secret": secret},
            )
            names = [
                m.get("name") for m in raw.get("matches", []) if m.get("external_id") == ext_id
            ]
        except Exception as exc:  # noqa: BLE001
            checks.append((f"precedent withheld: {ext_id}", False, f"precedent service: {exc}"))
            continue
        if not names:
            checks.append(
                (
                    f"precedent withheld: {ext_id}",
                    False,
                    "probe does not retrieve it unfiltered — fix blind.precedent_probe so the check means something",
                )
            )
            continue
        _, via_bridge = bridge_call(
            "match_historical_exploits", {"hypothesis": probe_q, "top_k": 25, "min_score": 0}
        )
        leaked = any(f"{n} [" in via_bridge for n in names)
        checks.append(
            (
                f"precedent withheld: {ext_id}",
                not leaked,
                f"corpus has {names[0]!r}; via bridge {'LEAKS' if leaked else 'withheld'}",
            )
        )

    text = task_text(incident).lower()
    giveaways = {v["file"] for v in incident["vectors"]} | {
        f for v in incident["vectors"] for f in v.get("functions", [])
    }
    giveaways |= set(blind.get("leak_markers", []))
    named = sorted(g for g in giveaways if g.lower() in text)
    checks.append(
        ("task names no graded file/function/marker", not named, ", ".join(named) or "clean")
    )
    return checks


def print_checks(checks) -> bool:
    ok = True
    for name, passed, detail in checks:
        ok &= passed
        print(f"[{'PASS' if passed else 'FAIL'}] {name} — {detail}")
    return ok


# --------------------------------------------------------------------------
# Commands
# --------------------------------------------------------------------------


def cmd_preflight(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    return 0 if print_checks(preflight(incident, args.target.resolve())) else 1


def cmd_dispatch(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    target = args.target.resolve()
    if not print_checks(preflight(incident, target)):
        print("preflight failed — not dispatching", file=sys.stderr)
        return 1
    body = {"chat": "audit", "deliverable": "once", "text": task_text(incident)}
    if args.dry_run:
        print(json.dumps(body, indent=2))
        return 0
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = RUNS / incident["id"] / stamp
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    meta = {
        "incident": incident["id"],
        "target": str(target),
        "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
        "desk": desk_url(),
        "company": os.environ.get("DESK_COMPANY", "codeguard-audit-desk"),
        "bridge_exclude": os.environ.get("AUDIT_MCP_EXCLUDE", ""),
        "precedent_exclude": os.environ.get("AUDIT_PRECEDENT_EXCLUDE", ""),
        "nudges": [],
    }
    (run_dir / "task.json").write_text(json.dumps(body, indent=2))
    meta["response"] = _http("POST", f"{meta['desk']}/api/v1/company/chat", body)
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    print(run_dir)
    return 0


def cmd_nudge(args) -> int:
    meta_path = args.run_dir / "run.json"
    meta = json.loads(meta_path.read_text())
    body = {"chat": "audit", "deliverable": "once", "text": args.text}
    response = _http("POST", f"{meta['desk']}/api/v1/company/chat", body)
    meta["nudges"].append(
        {"at": dt.datetime.now(dt.UTC).isoformat(), "text": args.text, "response": response}
    )
    meta_path.write_text(json.dumps(meta, indent=2))
    print(f"nudge #{len(meta['nudges'])} sent")
    return 0


def cmd_collect(args) -> int:
    run_dir: Path = args.run_dir
    meta = json.loads((run_dir / "run.json").read_text())
    target = Path(meta["target"])
    reports = (
        sorted((target / "audit-report").glob("*")) if (target / "audit-report").is_dir() else []
    )
    for f in reports:
        shutil.copy(f, run_dir / f.name)
    proofs_src = target / "test" / "auditagent" / "proof-of-code"
    if proofs_src.is_dir():
        shutil.copytree(proofs_src, run_dir / "proofs", dirs_exist_ok=True)
        forge = subprocess.run(
            ["forge", "test", "--match-path", "test/auditagent/proof-of-code/*"],
            cwd=target,
            capture_output=True,
            text=True,
            timeout=1800,
        )
        (run_dir / "forge-rerun.txt").write_text(forge.stdout + forge.stderr)
    data_dir = os.environ.get("OPENCOMPANY_DATA_DIR")
    if data_dir:
        company_dir = Path(data_dir) / "companies" / meta["company"]
        for name in ("events.jsonl", "usage.jsonl"):
            if (company_dir / name).exists():
                shutil.copy(company_dir / name, run_dir / name)
    meta["collected_at"] = dt.datetime.now(dt.UTC).isoformat()
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    report = next((run_dir / f.name for f in reports if f.suffix == ".html"), None) or next(
        (run_dir / f.name for f in reports if f.suffix in {".md", ".pdf"}), None
    )
    if report is None:
        print("no report found in target audit-report/", file=sys.stderr)
        return 1
    cmd = [
        sys.executable,
        str(HERE / "grade.py"),
        str(run_dir / "incident.toml"),
        str(report),
        "--json",
        str(run_dir / "score.json"),
    ]
    for flag, name in (("--forge", "forge-rerun.txt"), ("--events", "events.jsonl")):
        if (run_dir / name).exists():
            cmd += [flag, str(run_dir / name)]
    graded = subprocess.run(cmd, capture_output=True, text=True)
    (run_dir / "SCORE.md").write_text(graded.stdout)
    print(graded.stdout or graded.stderr)
    return graded.returncode


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("preflight", "dispatch"):
        p = sub.add_parser(name)
        p.add_argument("incident", type=Path)
        p.add_argument("--target", type=Path, required=True)
        if name == "dispatch":
            p.add_argument("--dry-run", action="store_true")
    p = sub.add_parser("nudge")
    p.add_argument("run_dir", type=Path)
    p.add_argument("text")
    p = sub.add_parser("collect")
    p.add_argument("run_dir", type=Path)
    args = ap.parse_args()
    return {
        "preflight": cmd_preflight,
        "dispatch": cmd_dispatch,
        "nudge": cmd_nudge,
        "collect": cmd_collect,
    }[args.cmd](args)


if __name__ == "__main__":
    raise SystemExit(main())
