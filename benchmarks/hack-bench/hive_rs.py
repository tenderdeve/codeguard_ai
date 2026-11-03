#!/usr/bin/env python3
"""Run a hack-bench incident through the Rust hive harness (`hive run`).

    hive_rs.py <incident.toml> [--port 8921] [--skeptic] [--coverage]
    hive_rs.py <incident.toml> --dry-run        # render + hive validate/dry-run, no agents

The playbook is hive_pack/audit.toml. Values the harness passes through without
templating (the bridge MCP entry, per-seat facet briefs, the refuter rules) are
filled here from run.py (facet_text, refute_text, start_bridge) into a 0600
playbook in the run directory, which is deleted when the run ends. The harness
writes its own run into <run-dir>/hive/; this script maps it to what
`run.py collect` grades.

Environment: as run.py (AUDIT_MCP_BEARER, PRECEDENT_SERVICE_SECRET, ...), plus
HIVE_HARNESS (checkout, default ~/Work/hive-harness), HIVE_BIN (binary, default
<checkout>/target/{release,debug}/hive) and HIVE_REV (refuse to run unless the
checkout is clean and at exactly this commit).
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import shutil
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
HARNESS = Path(os.environ.get("HIVE_HARNESS", Path.home() / "Work" / "hive-harness"))
FLAGS = ("skeptic", "coverage")
PLACEHOLDER = re.compile(r"\{(bridge_url|bridge_bearer|refute|facet_[a-z0-9_]+)\}")
CARD_FILE = re.compile(r'^(\s*)card_file\s*=\s*"([^"]+)"', re.MULTILINE)
ATTRIBUTION = re.compile(r"<!--.*?-->", re.DOTALL)
ROOM_NOTES = "(the notes, cross-review and proofs are in the room)"
REDACTED = "[REDACTED]"
DEFAULT_PORT = 8921
SECRET_ENV = {"AUDIT_MCP_BEARER", "PRECEDENT_SERVICE_SECRET"}
STANDARD_FUNCTIONS = frozenset({
    "deposit", "withdraw", "transfer", "transferFrom", "mint", "redeem", "approve",
    "balanceOf", "totalSupply", "totalAssets", "convertToShares", "convertToAssets",
    "previewDeposit", "previewMint", "previewWithdraw", "previewRedeem", "maxDeposit",
    "maxMint", "maxWithdraw", "maxRedeem", "allowance",
})


def toggle(text: str, enabled: set[str] | frozenset[str] = frozenset()) -> str:
    """Switch tagged lines: `#+<flag> ` lines are uncommented and `# -<flag>`
    lines dropped for each enabled flag."""
    unknown = set(enabled) - set(FLAGS)
    if unknown:
        raise ValueError(f"unknown playbook flags: {sorted(unknown)}")
    out = []
    for line in text.splitlines(keepends=True):
        for flag in enabled:
            if line.rstrip("\n").rstrip().endswith(f"# -{flag}"):
                line = ""
                break
            tag = f"#+{flag}"
            if line.startswith(tag + " ") or line.rstrip("\n") == tag:
                line = line[len(tag) + 1 :] if line.startswith(tag + " ") else "\n"
        out.append(line)
    return "".join(out)


def toml_escape(value: str) -> str:
    """`value` as the inside of a TOML basic string."""
    return json.dumps(value, ensure_ascii=False)[1:-1].replace("\x7f", "\\u007f")


def fill(text: str, values: dict[str, str]) -> str:
    """Fill run-time placeholders everywhere except multi-line strings, which are
    the harness's own `{var}` templates."""
    parts = text.split('"""')
    for i in range(0, len(parts), 2):
        parts[i] = PLACEHOLDER.sub(
            lambda m: toml_escape(values[m.group(1)]) if m.group(1) in values else m.group(0),
            parts[i],
        )
        left = [m.group(0) for m in PLACEHOLDER.finditer(parts[i]) if not _commented(parts[i], m)]
        if left:
            raise KeyError(f"unfilled run-time values: {', '.join(sorted(set(left)))}")
    return '"""'.join(parts)


def _commented(text: str, match: re.Match) -> bool:
    start = text.rfind("\n", 0, match.start()) + 1
    return text[start : match.start()].lstrip().startswith("#")


def card_text(path: Path) -> str:
    """A card as the seat sees it: the attribution comments stay in the file."""
    return ATTRIBUTION.sub("", path.read_text()).rstrip() + "\n"


def inline_cards(text: str, pack: Path = PACK, cards: bool = True) -> str:
    """`card_file` -> `card` with the card's text, so the rendered playbook can
    live outside the pack directory; without `cards`, no seat gets one."""
    return CARD_FILE.sub(
        lambda m: f'{m.group(1)}card = "{toml_escape(card_text(pack / m.group(2)))}"'
        if cards else "",
        text,
    )


def render(values: dict[str, str], enabled: set[str] | frozenset[str] = frozenset(),
           cards: bool = True, source: Path = PLAYBOOK) -> str:
    """The playbook the harness runs: flags applied, values filled, cards inlined."""
    text = inline_cards(fill(toggle(source.read_text(), enabled), values), source.parent, cards)
    tomllib.loads(text)
    return text


def run_values(incident: dict, bridge_url: str, bearer: str) -> dict[str, str]:
    values = {
        "bridge_url": bridge_url,
        "bridge_bearer": bearer,
        "refute": hb.refute_text(incident, ROOM_NOTES),
    }
    for facet in hb.facets():
        values[f"facet_{facet['id']}"] = hb.facet_text(incident, facet)
    return values


def brief_text(incident: dict) -> str:
    slices = "\n".join(f"- {f['id']}: {f['name']}" for f in hb.facets())
    return (
        f"Audit {incident['task']['protocol']}: four reviewers each own one "
        "slice of the audit checklist, then cross-review, then proofs, then report."
        f"\n\nSlices:\n{slices}"
    )


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def pack_sha256(pack: Path = PACK) -> str:
    """One digest over the playbook and every card, by relative path."""
    digest = hashlib.sha256()
    for path in sorted(p for p in pack.rglob("*") if p.is_file()):
        digest.update(path.relative_to(pack).as_posix().encode() + b"\0" + path.read_bytes() + b"\0")
    return digest.hexdigest()


def cards_text(pack: Path = PACK) -> str:
    """Every card as the seats see it."""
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


def git(*args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(HARNESS), *args], capture_output=True, text=True, check=True
    ).stdout.strip()


def harness_info() -> dict:
    """The harness commit this run uses; HIVE_REV pins it."""
    try:
        rev = git("rev-parse", "HEAD")
        dirty = bool(git("status", "--porcelain", "--untracked-files=no"))
    except (subprocess.CalledProcessError, FileNotFoundError):
        rev, dirty = None, None
    return {"checkout": str(HARNESS), "rev": rev, "dirty": dirty,
            "pinned": os.environ.get("HIVE_REV") or None, "bin": str(hive_bin())}


def hive_bin() -> Path:
    if os.environ.get("HIVE_BIN"):
        return Path(os.environ["HIVE_BIN"])
    for build in ("release", "debug"):
        if (HARNESS / "target" / build / "hive").exists():
            return HARNESS / "target" / build / "hive"
    return HARNESS / "target" / "release" / "hive"


def null_supported(harness: Path = HARNESS) -> bool:
    """Without the "@null" convention, extraArgs would hand Claude the literal
    string "@null" as the value of --strict-mcp-config."""
    return any('"@null"' in p.read_text(errors="replace")
               for p in (harness / "crates").rglob("*.rs"))


def pack_checks(incident: dict, harness: dict, cards: bool = True) -> list[tuple[str, bool, str]]:
    checks = []
    texts = {"playbook and brief": (PLAYBOOK.read_text() + "\n" + brief_text(incident), frozenset())}
    if cards:
        texts["cards"] = (cards_text(), card_allowlist(hb.all_incidents()))
    for where, (text, allow) in texts.items():
        leaks = held_out_leaks(hb.all_incidents(), text, where)
        checks.append((f"{where} repeat no held-out grader phrase", not leaks,
                       "; ".join(leaks) or "clean"))
        named = giveaways(incident, text, allow)
        checks.append((f"{where} name no graded file/function/marker", not named,
                       ", ".join(named) or "clean"))
    checks.append(("hive binary present", Path(harness["bin"]).exists(), harness["bin"]))
    checks.append(("harness turns \"@null\" into JSON null (strict-mcp-config)", null_supported(),
                   str(HARNESS / "crates")))
    pinned = harness["pinned"]
    if pinned:
        ok = bool(harness["rev"]) and harness["rev"].startswith(pinned) and not harness["dirty"]
        checks.append(("harness checkout at HIVE_REV, clean", ok,
                       f"{harness['rev']}{' (dirty)' if harness['dirty'] else ''} vs {pinned}"))
    return checks


def write_private(path: Path, text: str) -> None:
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(text)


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
    built = (rs.get("harness") or {}).get("git_rev")
    if built:
        harness["built_rev"] = built
        harness["rev_mismatch"] = bool(harness.get("rev")) and built != harness["rev"]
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


def dry_run(incident: dict, enabled: set[str], cards: bool) -> int:
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "audit.toml"
        path.write_text(render(run_values(incident, "<bridge_url>", REDACTED), enabled, cards))
        hive = str(hive_bin())
        brief = brief_text(incident)
        code = subprocess.run([hive, "validate", str(path)], check=False).returncode
        return code or subprocess.run([hive, "dry-run", str(path), "--brief", brief], check=False).returncode


def main_run(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    enabled = {f for f in FLAGS if getattr(args, f)}
    if args.dry_run:
        return dry_run(incident, enabled, args.cards)
    harness = harness_info()
    subprocess.run([sys.executable, str(HERE / "run.py"), "export", str(args.incident)],
                   check=True, cwd=HERE)
    target = hb.export_dest(incident)
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = hb.RUNS / incident["id"] / f"{stamp}-hivers"
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    rendered = run_dir / "playbook.rendered.toml"
    bridge, env = hb.start_bridge(incident, target, args.port, run_dir / "bridge.log")
    exit_code: int | str = "not started"
    try:
        checks = hb.preflight(incident, target, desk=False) + pack_checks(incident, harness, args.cards)
        if not hb.print_checks(checks):
            print("preflight failed — not running", file=sys.stderr)
            return 1
        values = run_values(incident, os.environ["BRIDGE_URL"], env["AUDIT_MCP_BEARER"])
        write_private(rendered, render(values, enabled, args.cards))
        redacted = render({**values, "bridge_bearer": REDACTED}, enabled, args.cards)
        (run_dir / "playbook.redacted.toml").write_text(redacted)
        meta = {
            "mode": "hive-rs",
            "harness": harness,
            "playbook": {
                "path": str(PLAYBOOK.relative_to(HERE)),
                "sha256": sha256(PLAYBOOK.read_bytes()),
                "pack_sha256": pack_sha256(),
                "redacted_sha256": sha256(redacted.encode()),
                "flags": sorted(enabled),
            },
            "incident": incident["id"],
            "target": str(target),
            "model": "opus",
            "facet_model": "sonnet",
            "skeptic": "claude" if "skeptic" in enabled else None,
            "coverage": "coverage" in enabled,
            "cards": args.cards,
            "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
            "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
            "checklist_sha256": hb.checklist_sha256(),
            "facets_sha256": sha256(hb.FACETS.read_bytes()),
            "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
        }
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        print(run_dir, flush=True)
        cmd = [harness["bin"], "run", str(rendered), "--workspace", str(target),
               "--run-dir", str(run_dir / "hive"), "--brief", brief_text(incident)]
        proc = subprocess.Popen(cmd, env={k: v for k, v in os.environ.items() if k not in SECRET_ENV})
        try:
            exit_code = proc.wait()
        except KeyboardInterrupt:
            try:
                exit_code = proc.wait(timeout=120)
            except subprocess.TimeoutExpired:
                proc.terminate()
                exit_code = proc.wait()
    finally:
        rendered.unlink(missing_ok=True)
        bridge.terminate()
        bridge.wait()
    meta = map_run(run_dir, meta)
    meta["exit_code"] = exit_code
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    args.run_dir = run_dir
    return hb.cmd_collect(args)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("incident", type=Path)
    p.add_argument("--port", type=int, default=DEFAULT_PORT)
    p.add_argument("--skeptic", action="store_true", help="add the skeptic seat (opus)")
    p.add_argument("--coverage", action="store_true", help="second blind pass over unreached cells")
    p.add_argument("--no-cards", dest="cards", action="store_false",
                   help="no role cards (the Python bench default)")
    p.add_argument("--dry-run", action="store_true", help="render and dry-run the playbook only")
    return main_run(p.parse_args())


if __name__ == "__main__":
    sys.exit(main())
