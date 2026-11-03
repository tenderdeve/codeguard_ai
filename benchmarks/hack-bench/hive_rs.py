#!/usr/bin/env python3
"""Run a hack-bench incident through the Rust hive harness (`hive run`).

    hive_rs.py <incident.toml> [--port 8921] [--skeptic] [--coverage] [--grade-partial]
    hive_rs.py <incident.toml> --dry-run        # hive validate + dry-run, no agents

The playbook is hive_pack/audit.toml, run as committed. Run-time values (bridge
URL and a per-run bearer, the facet briefs and cross-review peers per seat, the
refuter rules, the skeptic/coverage flags) go to the harness in a 0600 var file in
the run directory, deleted when the run ends. The harness writes its own run into
<run-dir>/hive/; this script maps it to what `run.py collect` grades.

Environment: as run.py (PRECEDENT_SERVICE_SECRET, ...), plus HIVE_HARNESS
(checkout, default ~/Work/hive-harness), HIVE_BIN (binary, default
<checkout>/target/{release,debug}/hive) and HIVE_REV (refuse to run unless the
binary was built clean from exactly this commit).
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import run as hb  # noqa: E402

PACK = HERE / "hive_pack"
PLAYBOOK = PACK / "audit.toml"
FLAGS = ("skeptic", "coverage")
ATTRIBUTION = re.compile(r"<!--.*?-->", re.DOTALL)
VERSION = re.compile(r"^hive \S+ \(([0-9a-f]{7,40})(-dirty)?\)\s*$")
ROOM_NOTES = "(the notes, cross-review and proofs are in the room)"
REDACTED = "[REDACTED]"
NULL_META = '"strict-mcp-config":null'
DEFAULT_PORT = 8921
STOP_GRACE = 120
SECRET_SUFFIXES = ("_API_KEY", "_SECRET", "_TOKEN", "_BEARER")
STANDARD_FUNCTIONS = frozenset({
    "deposit", "withdraw", "transfer", "transferFrom", "mint", "redeem", "approve",
    "balanceOf", "totalSupply", "totalAssets", "convertToShares", "convertToAssets",
    "previewDeposit", "previewMint", "previewWithdraw", "previewRedeem", "maxDeposit",
    "maxMint", "maxWithdraw", "maxRedeem", "allowance",
})


class Stopped(Exception):
    """SIGTERM or SIGHUP while a run is being set up or watched."""


def _stop(signum: int, _frame) -> None:
    raise Stopped(signal.Signals(signum).name)


def harness_dir() -> Path:
    return Path(os.environ.get("HIVE_HARNESS", Path.home() / "Work" / "hive-harness"))


def hive_bin() -> Path:
    if os.environ.get("HIVE_BIN"):
        return Path(os.environ["HIVE_BIN"])
    harness = harness_dir()
    for build in ("release", "debug"):
        if (harness / "target" / build / "hive").exists():
            return harness / "target" / build / "hive"
    return harness / "target" / "release" / "hive"


def run_vars(incident: dict, bridge_url: str, bearer: str,
             enabled: set[str] | frozenset[str] = frozenset()) -> dict:
    """Everything the playbook takes at run time, as the var file holds it."""
    facets = hb.facets()
    ids = [f["id"] for f in facets]
    return {
        "bridge_url": bridge_url,
        "bridge_bearer": bearer,
        "refute": hb.refute_text(incident, ROOM_NOTES),
        "facet": {f["id"]: hb.facet_text(incident, f) for f in facets},
        "peers": {i: ", ".join(o for o in ids if o != i) for i in ids},
        **{flag: "on" if flag in enabled else "off" for flag in FLAGS},
    }


def brief_text(incident: dict) -> str:
    slices = "\n".join(f"- {f['id']}: {f['name']}" for f in hb.facets())
    return (
        f"Audit {incident['task']['protocol']}: four reviewers each own one "
        "slice of the audit checklist, then cross-review, then proofs, then report."
        f"\n\nSlices:\n{slices}"
    )


def write_private(path: Path, text: str) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(text)


def scrubbed_env(env: dict[str, str] | None = None) -> dict[str, str]:
    """`env` without credentials: nothing the seats inherit can reach the desk."""
    env = os.environ if env is None else env
    return {k: v for k, v in env.items() if not k.upper().endswith(SECRET_SUFFIXES)}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def pack_sha256(pack: Path = PACK) -> str:
    """One digest over the playbook and every card, by relative path."""
    digest = hashlib.sha256()
    for path in sorted(p for p in pack.rglob("*") if p.is_file()):
        digest.update(path.relative_to(pack).as_posix().encode() + b"\0" + path.read_bytes() + b"\0")
    return digest.hexdigest()


# --------------------------------------------------------------------------
# Leak guards: what the seats are shown never repeats a held-out answer key
# --------------------------------------------------------------------------


def card_text(path: Path) -> str:
    """A card as the harness sends it: attribution comments stripped."""
    return ATTRIBUTION.sub("", path.read_text()).rstrip() + "\n"


def cards_text(pack: Path = PACK) -> str:
    return "\n".join(card_text(p) for p in sorted((pack / "cards").rglob("*.md"))
                     if p.name != "README.md")


def held_out_leaks(incidents: list[dict], text: str, where: str) -> list[str]:
    """Grader phrases of held-out incidents that agent-facing `text` repeats."""
    text = text.lower()
    return [
        f"{i['id']} {v['id']} {phrase!r} in {where}"
        for i in incidents
        if i.get("held_out")
        for v in i["vectors"]
        for phrase in v.get("mechanism_any", [])
        if phrase.lower() in text
    ]


def giveaways(incident: dict, text: str, allow: frozenset[str] = frozenset()) -> list[str]:
    """Graded files, functions and leak markers of `incident` that `text` names;
    function names in `allow` are skipped."""
    text = text.lower()
    names = {v["file"] for v in incident["vectors"]} | {
        f for v in incident["vectors"] for f in v.get("functions", []) if f not in allow
    }
    names |= set(incident.get("blind", {}).get("leak_markers", []))
    return sorted(n for n in names if re.search(rf"(?<!\w){re.escape(n.lower())}(?!\w)", text))


def card_allowlist(incidents: list[dict]) -> frozenset[str]:
    """STANDARD_FUNCTIONS minus every file and function a held-out incident grades."""
    graded = {
        name for i in incidents if i.get("held_out") for v in i["vectors"]
        for name in [v["file"], *v.get("functions", [])]
    }
    return STANDARD_FUNCTIONS - graded


# --------------------------------------------------------------------------
# Harness pin
# --------------------------------------------------------------------------


def hive_version(binary: Path) -> tuple[str, bool] | None:
    """(baked commit, dirty) from `hive --version`, or None."""
    try:
        out = subprocess.run([str(binary), "--version"], capture_output=True, text=True,
                             timeout=30, check=False).stdout
    except OSError:
        return None
    m = VERSION.match(out.strip())
    return (m.group(1), bool(m.group(2))) if m else None


def resolve_rev(rev: str, harness: Path) -> str | None:
    try:
        return subprocess.run(
            ["git", "-C", str(harness), "rev-parse", "--verify", "--quiet", f"{rev}^{{commit}}"],
            capture_output=True, text=True, check=True,
        ).stdout.strip() or None
    except (subprocess.CalledProcessError, OSError):
        return None


def harness_info(harness: Path | None = None, binary: Path | None = None) -> dict:
    """The harness this run uses: checkout state and what the binary was built from."""
    harness = harness or harness_dir()
    binary = binary or hive_bin()
    try:
        status = subprocess.run(["git", "-C", str(harness), "status", "--porcelain",
                                 "--untracked-files=no"], capture_output=True, text=True,
                                check=True).stdout
        dirty: bool | None = bool(status.strip())
    except (subprocess.CalledProcessError, OSError):
        dirty = None
    built = hive_version(binary)
    return {
        "checkout": str(harness),
        "rev": resolve_rev("HEAD", harness),
        "dirty": dirty,
        "pinned": os.environ.get("HIVE_REV") or None,
        "bin": str(binary),
        "built_rev": built[0] if built else None,
        "built_dirty": built[1] if built else None,
    }


def pin_check(harness: dict) -> tuple[bool, str]:
    """The binary must be built clean from exactly HIVE_REV (7+ hex)."""
    pin = harness.get("pinned") or ""
    if not re.fullmatch(r"[0-9a-f]{7,40}", pin):
        return False, f"HIVE_REV {pin!r} is not 7-40 lowercase hex"
    full = resolve_rev(pin, Path(harness["checkout"]))
    if full is None:
        return False, f"HIVE_REV {pin} is not a commit in {harness['checkout']}"
    built, dirty = harness.get("built_rev"), harness.get("built_dirty")
    if built is None:
        return False, f"{harness['bin']} --version names no commit"
    ok = built == full and not dirty
    return ok, f"binary {built}{'-dirty' if dirty else ''} vs HIVE_REV {full}"


# --------------------------------------------------------------------------
# Preflight on what the harness will actually send
# --------------------------------------------------------------------------


def dry_run_text(var_file: Path, brief: str, binary: Path | None = None) -> tuple[int, str]:
    """`hive dry-run` of the committed playbook with this run's var file."""
    done = subprocess.run(
        [str(binary or hive_bin()), "dry-run", str(PLAYBOOK), "--var-file", str(var_file),
         "--brief", brief],
        capture_output=True, text=True, check=False, env=scrubbed_env(),
    )
    return done.returncode, done.stdout + done.stderr


def pack_checks(incident: dict, harness: dict, rendered: str, secret_values: list[str] = ()
                ) -> list[tuple[str, bool, str]]:
    """Leak guards on the playbook, the brief, the cards and the rendered prompts;
    the binary, its pin and the null meta it sends."""
    incidents = hb.all_incidents()
    for value in secret_values:
        if value:
            rendered = rendered.replace(value, REDACTED)
    texts = {
        "playbook and brief": (PLAYBOOK.read_text() + "\n" + brief_text(incident), frozenset()),
        "rendered prompts": (rendered, frozenset()),
        "cards": (cards_text(), card_allowlist(incidents)),
    }
    checks = []
    for where, (text, allow) in texts.items():
        leaks = held_out_leaks(incidents, text, where)
        checks.append((f"{where} repeat no held-out grader phrase", not leaks,
                       "; ".join(leaks) or "clean"))
        named = giveaways(incident, text, allow)
        checks.append((f"{where} name no graded file/function/marker", not named,
                       ", ".join(named) or "clean"))
    checks.append(("hive binary present", Path(harness["bin"]).exists(), harness["bin"]))
    checks.append(("seats get strict-mcp-config as JSON null", NULL_META in rendered,
                   "found in dry-run" if NULL_META in rendered else "missing from dry-run"))
    if harness.get("pinned"):
        ok, detail = pin_check(harness)
        checks.append(("hive binary built clean from HIVE_REV", ok, detail))
    return checks


# --------------------------------------------------------------------------
# Rust run dir -> collect
# --------------------------------------------------------------------------


def tool_calls(acp_log: Path) -> dict[str, int]:
    """Tool calls per tool name from an ACP frame log."""
    calls: dict[str, int] = {}
    for line in acp_log.read_text(errors="replace").splitlines():
        try:
            update = json.loads(line).get("params", {}).get("update", {})
        except (json.JSONDecodeError, AttributeError):
            continue
        if not isinstance(update, dict) or update.get("sessionUpdate") != "tool_call":
            continue
        name = (
            ((update.get("_meta") or {}).get("claudeCode") or {}).get("toolName")
            or update.get("title")
            or update.get("kind")
            or "tool"
        )
        calls[name] = calls.get(name, 0) + 1
    return calls


def map_run(run_dir: Path, meta: dict, hive_dir: Path | None = None) -> dict:
    """Lay a Rust run directory (<run_dir>/hive) out the way `run.py collect` and
    grade.py read a Python hive run, and fold its run.json into `meta`."""
    hive_dir = hive_dir or run_dir / "hive"
    rs = json.loads((hive_dir / "run.json").read_text()) if (hive_dir / "run.json").exists() else {}
    calls: dict[str, int] = {}
    for log in sorted(hive_dir.glob("acp-*.jsonl")):
        seat = log.stem.removeprefix("acp-")
        shutil.copy(log, run_dir / f"transcript-{seat}.jsonl")
        for k, v in tool_calls(log).items():
            calls[k] = calls.get(k, 0) + v
    reviewers = {name for name, s in (rs.get("seats") or {}).items() if s.get("role") == "reviewer"}
    room = hive_dir / "room.jsonl"
    if room.exists():
        shutil.copy(room, run_dir / "room.jsonl")
        rows = [json.loads(line) for line in room.read_text().splitlines() if line.strip()]
        (run_dir / "hive.md").write_text("\n\n".join(
            f"### Reviewer: {r['seat']}\n\n{r['body']}" for r in rows
            if r.get("kind") == "post" and r.get("seat") in reviewers))
    for name in ("timeline.json", "ledger.json"):
        if (hive_dir / name).exists():
            shutil.copy(hive_dir / name, run_dir / name)
    report_name = (rs.get("files") or {}).get("report")
    if report_name and (hive_dir / report_name).exists():
        shutil.copy(hive_dir / report_name, run_dir / "final-message.md")
    seats = rs.get("seats") or {}
    duration = rs.get("duration_secs")
    harness = dict(meta.get("harness") or {})
    ran = (rs.get("harness") or {}).get("git_rev")
    if ran:
        harness["run_rev"] = ran
        harness["rev_mismatch"] = bool(harness.get("rev")) and ran.removesuffix("-dirty") != harness["rev"]
    playbook = dict(meta.get("playbook") or {})
    if (rs.get("playbook") or {}).get("sha256"):
        playbook["run_sha256"] = rs["playbook"]["sha256"]
    meta.update(
        harness=harness,
        playbook=playbook,
        stop_reason=rs.get("stop_reason"),
        error=rs.get("error"),
        duration_minutes=round(duration / 60, 1) if duration is not None else None,
        total_cost_usd=round(rs.get("total_cost_usd") or 0, 2),
        num_turns=sum(s.get("turns") or 0 for s in seats.values()),
        per_seat={
            n: {k: s.get(k) for k in ("role", "model", "turns", "timeouts", "wrap_ups",
                                      "errors", "refusal_retries", "cost_usd", "alive")}
            for n, s in seats.items()
        },
        interaction=(rs.get("room") or {}).get("interaction"),
        tool_calls=calls,
        finished_at=rs.get("ended_at"),
    )
    return meta


# --------------------------------------------------------------------------
# Run
# --------------------------------------------------------------------------


def export(incident_path: Path) -> None:
    subprocess.run([sys.executable, str(HERE / "run.py"), "export", str(incident_path)],
                   check=True, cwd=HERE)


def settle(proc: subprocess.Popen, forward: bool) -> int:
    """Let hive close its seats after a stop; SIGINT already reached it through
    the process group, SIGTERM/SIGHUP are forwarded."""
    if forward:
        proc.send_signal(signal.SIGTERM)
    try:
        return proc.wait(timeout=STOP_GRACE)
    except subprocess.TimeoutExpired:
        proc.terminate()
        try:
            return proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            return proc.wait()


def cleanup(proc: subprocess.Popen | None, bridge, var_file: Path) -> None:
    var_file.unlink(missing_ok=True)
    if proc is not None and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    if bridge is not None:
        bridge.terminate()
        try:
            bridge.wait(timeout=10)
        except subprocess.TimeoutExpired:
            bridge.kill()
            bridge.wait()


def dry_run(incident: dict, enabled: set[str]) -> int:
    with tempfile.TemporaryDirectory() as tmp:
        var_file = Path(tmp) / "vars.json"
        write_private(var_file, json.dumps(run_vars(incident, "http://127.0.0.1:1/mcp",
                                                    REDACTED, enabled)))
        hive = str(hive_bin())
        code = subprocess.run([hive, "validate", str(PLAYBOOK), "--var-file", str(var_file)],
                              check=False).returncode
        return code or subprocess.run(
            [hive, "dry-run", str(PLAYBOOK), "--var-file", str(var_file),
             "--brief", brief_text(incident)], check=False).returncode


def main_run(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    enabled = {f for f in FLAGS if getattr(args, f)}
    if args.dry_run:
        return dry_run(incident, enabled)
    harness = harness_info()
    export(args.incident)
    target = hb.export_dest(incident)
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = hb.RUNS / incident["id"] / f"{stamp}-hivers"
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    var_file = run_dir / "vars.json"
    os.environ["AUDIT_MCP_BEARER"] = secrets.token_urlsafe(32)
    previous = {s: signal.signal(s, _stop) for s in (signal.SIGTERM, signal.SIGHUP)}
    proc = bridge = None
    meta: dict = {}
    interrupted: str | None = None
    exit_code: int | str = "not started"
    try:
        try:
            bridge, env = hb.start_bridge(incident, target, args.port, run_dir / "bridge.log")
            bearer = env["AUDIT_MCP_BEARER"]
            values = run_vars(incident, os.environ["BRIDGE_URL"], bearer, enabled)
            write_private(var_file, json.dumps(values))
            redacted = json.dumps({**values, "bridge_bearer": REDACTED}, indent=2)
            (run_dir / "vars.redacted.json").write_text(redacted)
            code, rendered = dry_run_text(var_file, brief_text(incident))
            checks = hb.preflight(incident, target, desk=False)
            checks.append(("hive dry-run of the playbook with this run's vars", code == 0,
                           f"exit {code}"))
            checks += pack_checks(incident, harness, rendered, [bearer])
            if not hb.print_checks(checks):
                print("preflight failed — not running", file=sys.stderr)
                return 1
            meta = {
                "mode": "hive-rs",
                "harness": harness,
                "playbook": {
                    "path": str(PLAYBOOK.relative_to(HERE)),
                    "sha256": sha256(PLAYBOOK.read_bytes()),
                    "pack_sha256": pack_sha256(),
                    "vars_redacted_sha256": sha256(redacted.encode()),
                    "flags": sorted(enabled),
                },
                "incident": incident["id"],
                "target": str(target),
                "model": "opus",
                "facet_model": "sonnet",
                "skeptic": "claude" if "skeptic" in enabled else None,
                "coverage": "coverage" in enabled,
                "cards": True,
                "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
                "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
                "checklist_sha256": hb.checklist_sha256(),
                "facets_sha256": sha256(hb.FACETS.read_bytes()),
                "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
            }
            (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
            print(run_dir, flush=True)
            proc = subprocess.Popen(
                [harness["bin"], "run", str(PLAYBOOK), "--workspace", str(target),
                 "--run-dir", str(run_dir / "hive"), "--var-file", str(var_file),
                 "--brief", brief_text(incident)],
                env=scrubbed_env(),
            )
            exit_code = proc.wait()
        except (KeyboardInterrupt, Stopped) as stop:
            interrupted = str(stop) or "SIGINT"
            if proc is not None and proc.poll() is None:
                exit_code = settle(proc, forward=isinstance(stop, Stopped))
            elif proc is not None:
                exit_code = proc.returncode
    finally:
        for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
        try:
            cleanup(proc, bridge, var_file)
        finally:
            signal.signal(signal.SIGINT, signal.default_int_handler)
            for s, handler in previous.items():
                signal.signal(s, handler)
    if proc is None:
        print(f"stopped before the run started ({interrupted})", file=sys.stderr)
        return 130
    meta = map_run(run_dir, meta)
    meta["exit_code"] = exit_code
    meta["interrupted"] = interrupted
    meta["graded"] = meta["stop_reason"] == "completed" or args.grade_partial
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    if not meta["graded"]:
        why = f"stop_reason {meta['stop_reason']}" + (f" after {interrupted}" if interrupted else "")
        print(f"not grading {run_dir}: {why}; pass --grade-partial to grade it anyway",
              file=sys.stderr)
        return 130 if interrupted else 1
    args.run_dir = run_dir
    return hb.cmd_collect(args)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("incident", type=Path)
    p.add_argument("--port", type=int, default=DEFAULT_PORT)
    p.add_argument("--skeptic", action="store_true", help="add the skeptic seat (opus)")
    p.add_argument("--coverage", action="store_true", help="second blind pass over unreached cells")
    p.add_argument("--grade-partial", action="store_true",
                   help="grade a run that did not complete (interrupted or error)")
    p.add_argument("--dry-run", action="store_true", help="validate and dry-run the playbook only")
    return main_run(p.parse_args())


if __name__ == "__main__":
    sys.exit(main())
