#!/usr/bin/env python3
"""Blind benchmark runner for the CodeGuard audit desk.

    run.py reset                                               # archive desk memory, install seat sandbox
    run.py export    <incident.toml>                           # clean copy of the graded commit, no .git
    run.py preflight <incident.toml> [--target <dir>]          # checks only
    run.py dispatch  <incident.toml> [--target <dir>] [--dry-run]
    run.py nudge     <run-dir> "<operator text>"               # logged, counted
    run.py collect   <run-dir>                                 # report+proofs+forge+grade
    run.py headless  <incident.toml> [--model opus]            # one agent, bridge tools only
    run.py hive      <incident.toml> [--model opus]            # four blind facet reviewers, then a refuter

Environment (same as the desk): AUDIT_MCP_BEARER, PRECEDENT_SERVICE_SECRET,
optional BRIDGE_URL (default http://127.0.0.1:8900/mcp), PRECEDENT_SERVICE_URL,
DESK_URL (default http://127.0.0.1:$(cat ~/Work/.desk-port)), DESK_COMPANY.

`dispatch` refuses to start unless every preflight check passes, so a run is
blind by construction: the bridge withholds the answer key, the precedent
corpus withholds the target incident, the target is a fresh export of the graded
commit (no git history, no answer-key dirs), and the task text names none of the
graded files or functions.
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
import time
import tomllib
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECKLIST = HERE.parents[1] / "backend" / "mcp_bridge" / "audit_checklist.md"
sys.path.insert(0, str(HERE.parents[1] / "backend"))
from core.integrations.lessons import exclusion  # noqa: E402
from mcp_bridge import precedent_filter

RUNS = HERE / "runs"
FACETS = HERE / "facets.toml"
EXPORTS = HERE / "exports"
BLIND_ROOT = Path(
    os.environ.get(
        "HACKBENCH_BLIND_ROOT", str(Path.home() / "Work" / "targets" / "blind")
    )
)
DIGEST_SKIP = {"out", "cache", "broadcast", "node_modules", "audit-report"}

# Desk state a seat can recall across runs, relative to OPENCOMPANY_DATA_DIR.
DESK_MEMORY = [
    "companies/{company}/events.jsonl",
    "companies/{company}/hive",
    "companies/{company}/journal.jsonl",
    "companies/{company}/runs.jsonl",
    "companies/{company}/tasks.json",
    "companies/{company}/usage.jsonl",
    "companies/{company}/ledger.jsonl",
    "companies/{company}/memory",
    "companies/{company}/workspace/agents",
    "companies/{company}/workspace/artifacts",
    "companies/{company}/workspace/.workspace-index.json",
    "harness/{company}",
    "openhuman/workspace/artifacts",
    "openhuman/workspace/session_raw",
    "openhuman/workspace/sessions",
    "openhuman/workspace/session_db",
    "openhuman/workspace/tinyagents_store",
    "openhuman/workspace/memory",
]
CLAUDE_PROJECTS = Path.home() / ".claude" / "projects"
SKIP_DIRS = {"acp-tools", "node_modules"}

SANDBOX = HERE / "seat-sandbox"
DESK_SEATS = ["lead_auditor", "precedent_analyst", "reviewer", "verifier"]
CODEX_HOME = Path(
    os.environ.get(
        "HACKBENCH_CODEX_HOME", str(Path.home() / "Work" / ".codeguard-codex-home")
    )
)
ARCHIVE_ROOT = Path(
    os.environ.get(
        "HACKBENCH_ARCHIVE_ROOT", str(Path.home() / "Work" / ".hackbench-archives")
    )
)
CODEX_REQUIRED = [
    'approval_policy = "never"',
    'sandbox_mode = "workspace-write"',
    'web_search = "disabled"',
    "network_access = false",
    "apps = false",
    "standalone_web_search = false",
    "memories = false",
]


def _http(
    method: str,
    url: str,
    body: dict | None = None,
    headers: dict | None = None,
    timeout: int = 60,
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
    return (
        f"http://127.0.0.1:{port_file.read_text().strip()}"
        if port_file.exists()
        else ""
    )


def task_text(incident: dict, single: bool = False) -> str:
    """The audit brief; `single` omits the desk delegation paragraph."""
    t = incident["task"]
    delegation = (
        "" if single else (HERE / "task-delegation.md").read_text().strip() + "\n\n"
    )
    return (
        (HERE / "task-template.md")
        .read_text()
        .format(
            protocol=t["protocol"],
            scope=t["scope"],
            out_of_scope=t["out_of_scope"],
            report_name=f"{t['protocol'].lower().replace(' ', '-')}-audit.pdf",
            delegation=delegation,
        )
        .strip()
    )


def _brief(name: str, incident: dict, **fields: str) -> str:
    t = incident["task"]
    return (
        (HERE / name)
        .read_text()
        .format(
            protocol=t["protocol"],
            scope=t["scope"],
            out_of_scope=t["out_of_scope"],
            report_name=f"{t['protocol'].lower().replace(' ', '-')}-audit.pdf",
            **fields,
        )
        .strip()
    )


def facets() -> list[dict]:
    return tomllib.loads(FACETS.read_text())["facets"]


def facet_text(incident: dict, facet: dict) -> str:
    return _brief(
        "task-facet.md",
        incident,
        facet_name=facet["name"],
        facet_classes=facet["classes"],
        facet_focus=facet["focus"].strip(),
    )


def refute_text(incident: dict, notes: str) -> str:
    return _brief("task-refute.md", incident, notes=notes)


# --------------------------------------------------------------------------
# Export: the target the desk sees is a plain copy of one commit
# --------------------------------------------------------------------------


def _expand(path: str) -> Path:
    return Path(os.path.expanduser(path)).resolve()


def git_archive(
    repo: Path,
    rev: str,
    dest: Path,
    recurse: bool = True,
    only: list[str] | None = None,
) -> None:
    """Extract `rev` of `repo` into `dest`, recursing into submodules at the commits
    `rev` pins them to (taken from the submodule's local object store). `only`
    limits the recursion to those top-level submodule paths (others stay empty)."""
    dest.mkdir(parents=True, exist_ok=True)
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", rev],
        capture_output=True,
        check=True,
    )
    subprocess.run(["tar", "-x", "-C", str(dest)], input=archive.stdout, check=True)
    tree = subprocess.run(
        ["git", "-C", str(repo), "ls-tree", "-r", rev],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    for line in tree.splitlines():
        meta, path = line.split("\t", 1)
        mode, kind, sha = meta.split()
        if kind != "commit" or not recurse:
            continue
        if only is None:
            git_archive(repo / path, sha, dest / path)
        elif path in only or (only == ["*"] and (repo / path / ".git").exists()):
            git_archive(repo / path, sha, dest / path, only=["*"])


def _walk_files(root: Path):
    for dirpath, dirnames, filenames in os.walk(root):
        rel = Path(dirpath).relative_to(root)
        if rel == Path("."):
            dirnames[:] = [d for d in dirnames if d not in DIGEST_SKIP]
        dirnames.sort()
        for name in sorted(filenames):
            yield Path(dirpath) / name


def export_digest(root: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    count = 0
    for path in _walk_files(root):
        if path.is_symlink():
            continue
        h.update(path.relative_to(root).as_posix().encode() + b"\0")
        h.update(hashlib.sha256(path.read_bytes()).digest())
        count += 1
    return h.hexdigest(), count


def git_dirs(root: Path) -> list[str]:
    found = []
    for dirpath, dirnames, filenames in os.walk(root):
        if ".git" in dirnames or ".git" in filenames:
            found.append(str(Path(dirpath) / ".git"))
        dirnames[:] = [d for d in dirnames if d != ".git"]
    return found


def strip_withheld(root: Path, patterns: list[str]) -> list[str]:
    """Delete withheld paths as the bridge matches them: "dir/" at any depth,
    other patterns as globs anywhere."""
    removed = []
    for pattern in patterns:
        if pattern.endswith("/"):
            name = pattern.rstrip("/")
            hits = sorted(
                (p for p in root.rglob(name) if p.is_dir()), key=lambda p: len(p.parts)
            )
            for path in hits:
                if path.exists():
                    shutil.rmtree(path)
                    rel = path.relative_to(root).as_posix()
                    removed.append(pattern if rel == name else rel + "/")
        else:
            for path in root.rglob(pattern):
                if path.is_file():
                    path.unlink()
                    removed.append(path.relative_to(root).as_posix())
    return removed


VENDOR = HERE / ".vendor-cache"


def vendor(rel: str, src: dict, dest: Path) -> None:
    """Replace a dependency with the version that existed at the graded commit."""
    path = dest / rel
    if path.exists() or path.is_symlink():
        shutil.rmtree(
            path
        ) if path.is_dir() and not path.is_symlink() else path.unlink()
    path.mkdir(parents=True)
    if "git" in src:
        repo = VENDOR / src["git"].rstrip("/").split("/")[-1]
        if not repo.exists():
            VENDOR.mkdir(exist_ok=True)
            subprocess.run(["git", "clone", "-q", src["git"], str(repo)], check=True)
        git_archive(repo, src["rev"], path, recurse=False)
    elif "npm" in src:
        cache = VENDOR / "npm"
        cache.mkdir(parents=True, exist_ok=True)
        tgz = subprocess.run(
            ["npm", "pack", "-q", src["npm"]],
            cwd=cache,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.split()[-1]
        subprocess.run(
            ["tar", "-xzf", str(cache / tgz), "-C", str(path), "--strip-components=1"],
            check=True,
        )


def export_dest(incident: dict) -> Path:
    return _expand(incident["export"]["dest"])


def disable_ffi(root: Path) -> list[str]:
    """Set `ffi = false` in the export's root foundry.toml."""
    toml = root / "foundry.toml"
    if not toml.exists():
        return []
    text = toml.read_text()
    new = re.sub(r"(?m)^(\s*ffi\s*=\s*)true\b", r"\1false", text)
    if new == text:
        return []
    toml.write_text(new)
    return ["foundry.toml"]


def cmd_export(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    spec = incident["export"]
    source, dest = _expand(spec["source"]), export_dest(incident)
    if BLIND_ROOT.resolve() not in dest.parents:
        print(
            f"refusing: export dest {dest} is not under {BLIND_ROOT}", file=sys.stderr
        )
        return 1
    if dest.exists():
        shutil.rmtree(dest)
    git_archive(source, incident["commit"], dest, only=spec.get("submodules"))
    removed = strip_withheld(dest, incident.get("blind", {}).get("path_exclude", []))
    sanitized = disable_ffi(dest)
    for rel in spec.get("copy_from_source", []):
        shutil.copytree(
            source / rel,
            dest / rel,
            symlinks=True,
            ignore=shutil.ignore_patterns(".git"),
        )
    for rel, src in spec.get("vendor", {}).items():
        vendor(rel, src, dest)
    for link, points_to in spec.get("links", {}).items():
        (dest / link).parent.mkdir(parents=True, exist_ok=True)
        (dest / link).symlink_to(points_to)
    leftovers = git_dirs(dest)
    if leftovers:
        print(f"export still has git metadata: {leftovers[:3]}", file=sys.stderr)
        return 1
    built = None
    if spec.get("build", True):
        forge = subprocess.run(
            ["forge", "build"], cwd=dest, capture_output=True, text=True, timeout=1800
        )
        built = forge.returncode == 0
        if not built:
            print(forge.stdout[-2000:] + forge.stderr[-2000:], file=sys.stderr)
    digest, count = export_digest(dest)
    EXPORTS.mkdir(exist_ok=True)
    manifest = {
        "incident": incident["id"],
        "commit": incident["commit"],
        "dest": str(dest),
        "digest": digest,
        "files": count,
        "withheld": removed,
        "ffi_disabled": sanitized,
        "forge_build_ok": built,
        "exported_at": dt.datetime.now(dt.UTC).isoformat(),
    }
    (EXPORTS / f"{incident['id']}.json").write_text(json.dumps(manifest, indent=2))
    print(
        f"exported {incident['commit'][:12]} -> {dest}  ({count} files, "
        f"withheld {len(removed)}, forge build {'ok' if built else built})"
    )
    print(f"point the bridge at it: AUDIT_MCP_ROOT={dest}")
    return 0 if built is not False else 1


# --------------------------------------------------------------------------
# Preflight
# --------------------------------------------------------------------------


def named_giveaways(incident: dict, single: bool) -> list[str]:
    """Graded files, functions and leak markers that the brief or checklist names."""
    briefs = [task_text(incident, single=single), refute_text(incident, "")]
    briefs += [facet_text(incident, f) for f in facets()]
    text = ("\n".join(briefs) + CHECKLIST.read_text()).lower()
    giveaways = {v["file"] for v in incident["vectors"]} | {
        f for v in incident["vectors"] for f in v.get("functions", [])
    }
    giveaways |= set(incident.get("blind", {}).get("leak_markers", []))
    return sorted(
        g for g in giveaways if re.search(rf"(?<!\w){re.escape(g.lower())}(?!\w)", text)
    )


def held_out_leaks(incidents: list[dict]) -> list[str]:
    """Grader phrases of held-out incidents that any brief repeats. Briefs are
    tuned on other incidents; this keeps that tuning from reaching held-out keys."""
    leaks = []
    for incident in incidents:
        if not incident.get("held_out"):
            continue
        briefs = {
            "task": task_text(incident, single=True),
            "refute": refute_text(incident, ""),
        }
        briefs |= {f"facet {f['id']}": facet_text(incident, f) for f in facets()}
        for vector in incident["vectors"]:
            phrases = vector.get("mechanism_any", []) + vector.get("mechanism_unordered", [])
            for phrase in phrases:
                leaks += [
                    f"{incident['id']} {vector['id']} {phrase!r} in {name}"
                    for name, text in briefs.items()
                    if phrase.lower() in text.lower()
                ]
    return leaks


def all_incidents() -> list[dict]:
    return exclusion.load_incidents(HERE / "incidents")


def preflight(
    incident: dict, target: Path, desk: bool = True
) -> list[tuple[str, bool, str]]:
    checks: list[tuple[str, bool, str]] = []
    blind = incident.get("blind", {})
    withheld = blind.get("precedent_exclude", [])
    checks.append(
        (
            "incident lists the precedents to withhold",
            bool(withheld),
            ", ".join(withheld) or "set blind.precedent_exclude to the protocol's slug",
        )
    )

    checks += export_checks(incident, target)

    try:
        err, listing = bridge_call("list_contracts", {})
        checks.append(
            (
                "bridge reachable, serving target",
                not err and ("Solidity sources" in listing or ".sol" in listing),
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

    if withheld:
        checks.append(precedent_check(incident, target))
        checks.append(lessons_check(incident, target))

    leaks = held_out_leaks(all_incidents())
    checks.append(
        ("briefs repeat no held-out grader phrase", not leaks, "; ".join(leaks) or "clean")
    )

    named = named_giveaways(incident, single=not desk)
    checks.append(
        (
            "task and checklist name no graded file/function/marker",
            not named,
            ", ".join(named) or "clean",
        )
    )

    if not desk:
        return checks
    if not os.environ.get("OPENCOMPANY_DATA_DIR"):
        checks.append(
            ("desk has no memory of target", False, "OPENCOMPANY_DATA_DIR not set")
        )
    else:
        markers = [incident["task"]["protocol"], target.name]
        markers += [v["file"] for v in incident["vectors"]]
        hits = desk_memory_hits(markers)
        checks.append(
            (
                "desk has no memory of target",
                not hits,
                "clean"
                if not hits
                else f"{len(hits)} files, e.g. {hits[0]} — run `run.py reset`",
            )
        )
    checks += sandbox_checks(incident, target)
    return checks


def probe_anchor(target: Path) -> str | None:
    """Any function in the target, to anchor the preflight precedent probe."""
    for path in sorted(target.rglob("*.sol")):
        rel = path.relative_to(target)
        if not path.is_file() or set(rel.parts) & {"lib", "node_modules", "out", "cache", "test"}:
            continue
        found = re.search(r"\bfunction\s+([A-Za-z_]\w*)\s*\(", path.read_text(errors="replace"))
        if found:
            return f"{rel.as_posix()}:{found.group(1)}"
    return None


def precedent_check(incident: dict, target: Path) -> tuple[str, bool, str]:
    """The bridge withholds every corpus hit naming a withheld term, checked with a
    probe that retrieves the incident from the unfiltered service."""
    blind = incident["blind"]
    withheld = blind["precedent_exclude"]
    name = f"precedents withheld: {', '.join(withheld)}"
    probe_q = (
        blind.get("precedent_probe")
        or f"{incident['task']['protocol']} exploit: {incident.get('bug_class', '')}"
    )
    service = os.environ.get(
        "PRECEDENT_SERVICE_URL", "http://127.0.0.1:8000/internal/precedents/match"
    )
    try:
        raw = _http(
            "POST",
            service,
            {"hypothesis": probe_q, "top_k": 25, "min_score": 0},
            {"X-Claim-Secret": os.environ.get("PRECEDENT_SERVICE_SECRET", "")},
        )
    except Exception as exc:  # noqa: BLE001
        return name, False, f"precedent service: {exc}"
    in_corpus = [
        m.get("name") for m in raw.get("matches", []) if precedent_filter.withheld_by(m, withheld)
    ]
    if not in_corpus and blind.get("precedent_probe"):
        return (
            name,
            False,
            "probe does not retrieve it unfiltered — fix blind.precedent_probe so the check means something",
        )
    anchor = probe_anchor(target)
    if anchor is None:
        return name, False, "no Solidity function in the target to anchor the probe"
    err, via_bridge = bridge_call(
        "match_historical_exploits",
        {"anchor": anchor, "hypothesis": probe_q, "top_k": 25, "min_score": 0},
    )
    if err:
        return name, False, f"bridge refused the probe: {via_bridge[:80]}"
    leaked = precedent_filter.mentions(via_bridge, withheld)
    seen = f"corpus has {len(in_corpus)} (e.g. {in_corpus[0]!r})" if in_corpus else "probe retrieves none"
    return name, not leaked, f"{seen}; via bridge {'LEAKS ' + ', '.join(leaked) if leaked else 'withheld'}"


def lessons_check(incident: dict, target: Path) -> tuple[str, bool, str]:
    """The lesson corpus was built against today's incident terms, and recall_lessons
    through the bridge returns no withheld term or leak marker."""
    name = "lessons withhold incident terms"
    anchor = probe_anchor(target)
    if anchor is None:
        return name, False, "no Solidity function in the target to anchor the probe"
    focus = f"{incident['task']['protocol']} {incident.get('bug_class', '')}".strip()
    service = precedent_filter.lessons_url(
        os.environ.get("PRECEDENT_SERVICE_URL", "http://127.0.0.1:8000/internal/precedents/match")
    )
    try:
        raw = _http("POST", service, {"query": focus, "top_k": 5}, {"X-Claim-Secret": precedent_secret()})
    except Exception as exc:  # noqa: BLE001
        return name, False, f"lessons service: {exc}"
    built_for = raw.get("terms_sha256")
    if built_for is not None and built_for != exclusion.terms_sha256(all_incidents()):
        return name, False, "corpus built for other incident terms — rebuild it (build_audit_lessons)"
    err, out = bridge_call("recall_lessons", {"anchor": anchor, "focus": focus, "top_k": 5})
    if err:
        return name, False, f"bridge refused the probe: {out[:80]}"
    leaked = precedent_filter.names_term(out, exclusion.query_terms(incident))
    if leaked:
        return name, False, f"LEAKS {', '.join(leaked)}"
    if built_for is None:
        return name, True, "corpus empty"
    return name, True, "corpus unavailable" if "unavailable" in out else "withheld"


def export_checks(incident: dict, target: Path) -> list[tuple[str, bool, str]]:
    """The target must be the unmodified export of the graded commit: same
    fingerprint as when exported (so no leftover report/proofs) and no git history."""
    manifest_path = EXPORTS / f"{incident['id']}.json"
    if "export" not in incident or not manifest_path.exists():
        return [
            ("target is a fresh export", False, f"run `run.py export {incident['id']}`")
        ]
    manifest = json.loads(manifest_path.read_text())
    gits = git_dirs(target) if target.is_dir() else ["missing"]
    digest, count = export_digest(target) if target.is_dir() else ("", 0)
    leftovers = [
        p for p in ("audit-report", "test/auditagent") if (target / p).exists()
    ]
    return [
        (
            "target has no git history",
            not gits,
            "none" if not gits else gits[0],
        ),
        (
            "target is a fresh export of the graded commit",
            str(target) == manifest["dest"]
            and digest == manifest["digest"]
            and not leftovers,
            f"{incident['commit'][:12]}, {count} files"
            if digest == manifest["digest"] and not leftovers
            else f"changed since export ({leftovers or 'digest differs'}) — re-run `run.py export`",
        ),
    ]


def _company() -> str:
    return os.environ.get("DESK_COMPANY", "codeguard-audit-desk")


def _claude_seat_dirs() -> list[Path]:
    slug = _company().replace("_", "-")
    if not CLAUDE_PROJECTS.is_dir():
        return []
    return [
        d
        for d in CLAUDE_PROJECTS.iterdir()
        if d.is_dir() and slug in d.name and "harness" in d.name
    ]


def desk_memory_hits(markers: list[str]) -> list[str]:
    """Files the desk could recall that mention any marker (case-insensitive)."""
    data_dir = os.environ.get("OPENCOMPANY_DATA_DIR")
    roots = [Path(data_dir)] if data_dir else []
    roots += _claude_seat_dirs()
    if CODEX_HOME.is_dir():
        roots.append(CODEX_HOME)
    needles = [m.lower().encode() for m in markers if m]
    hits: list[str] = []
    for root in roots:
        for path in root.rglob("*"):
            rel_parts = path.relative_to(root).parts
            if any(p.startswith("archive-") or p in SKIP_DIRS for p in rel_parts):
                continue
            if not path.is_file() or path.stat().st_size > 50_000_000:
                continue
            try:
                blob = path.read_bytes().lower()
            except OSError:
                continue
            if any(n in blob for n in needles):
                hits.append(str(path))
    return hits


def claude_seat_settings() -> str:
    tpl = (SANDBOX / "claude-settings.json").read_text()
    parent = os.environ.get(
        "HACKBENCH_TARGET_PARENT", str(Path.home() / "Work" / "targets")
    )
    return (
        tpl.replace("{{HACKBENCH_ROOT}}", str(HERE.parents[1]))
        .replace("{{TARGET_PARENT}}", parent)
        .replace("{{ARCHIVE_ROOT}}", str(ARCHIVE_ROOT))
    )


def answer_key_copies(names: list[str], roots: list[Path]) -> list[str]:
    """Directories named like a withheld dir anywhere a seat can reach."""
    found: list[str] = []
    for root in roots:
        if not root.is_dir():
            continue
        for path in root.rglob("*"):
            if path.is_dir() and path.name in names and not path.is_symlink():
                found.append(str(path))
    return found


def seat_workspaces(data_dir: Path) -> list[Path]:
    """Every cwd an ACP seat may run in, under both seat-name spellings."""
    base = data_dir / "harness" / _company()
    names = {n for seat in DESK_SEATS for n in (seat, seat.replace("_", "-"))}
    return [base / n / "workspace" for n in sorted(names)]


def install_seat_sandbox(data_dir: Path) -> list[str]:
    done = []
    settings = claude_seat_settings()
    for ws in seat_workspaces(data_dir):
        target = ws / ".claude" / "settings.json"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(settings)
        done.append(str(target))
    CODEX_HOME.mkdir(mode=0o700, parents=True, exist_ok=True)
    (CODEX_HOME / "config.toml").write_text((SANDBOX / "codex-config.toml").read_text())
    auth = Path.home() / ".codex" / "auth.json"
    if auth.exists() and not (CODEX_HOME / "auth.json").exists():
        shutil.copy(auth, CODEX_HOME / "auth.json")
        (CODEX_HOME / "auth.json").chmod(0o600)
    done.append(str(CODEX_HOME / "config.toml"))
    return done


def desk_process_env() -> str:
    """Environment of the running desktop app (macOS ``ps eww``), or ''."""
    pids = subprocess.run(
        ["pgrep", "-f", "target/debug/opencompany-desktop"],
        capture_output=True,
        text=True,
    ).stdout.split()
    if not pids:
        return ""
    return subprocess.run(
        ["ps", "eww", "-p", pids[0]], capture_output=True, text=True
    ).stdout


def sandbox_checks(incident: dict, target: Path) -> list[tuple[str, bool, str]]:
    checks: list[tuple[str, bool, str]] = []
    excluded = [
        p for p in incident.get("blind", {}).get("path_exclude", []) if p.endswith("/")
    ]
    present = [p for p in excluded if (target / p.rstrip("/")).exists()]
    checks.append(
        (
            "answer-key dirs absent from target (run.py export)",
            not present,
            "absent" if not present else f"present: {', '.join(present)}",
        )
    )
    data_dir = os.environ.get("OPENCOMPANY_DATA_DIR")
    if data_dir:
        stray = sorted(str(p) for p in Path(data_dir).glob("archive-*"))
        copies = answer_key_copies(
            [p.rstrip("/").split("/")[-1] for p in excluded],
            [Path(data_dir), ARCHIVE_ROOT],
        )
        checks.append(
            (
                "no answer-key copy reachable (data dir, archives)",
                not stray and not copies,
                "clean"
                if not stray and not copies
                else f"archive in data dir: {stray[:1]}"
                if stray
                else f"copy: {copies[0]}",
            )
        )
    cfg_path = CODEX_HOME / "config.toml"
    cfg = cfg_path.read_text() if cfg_path.exists() else ""
    missing = [k for k in CODEX_REQUIRED if k not in cfg]
    codex_env = f"CODEX_HOME={CODEX_HOME}" in desk_process_env()
    detail = (
        f"missing {missing}"
        if missing
        else ("desk not launched with CODEX_HOME" if not codex_env else str(CODEX_HOME))
    )
    checks.append(
        (
            "codex seats offline (isolated CODEX_HOME in desk env)",
            not missing and codex_env,
            detail,
        )
    )
    data_dir = os.environ.get("OPENCOMPANY_DATA_DIR")
    if data_dir:
        expected = claude_seat_settings()
        bad = [
            str(ws)
            for ws in seat_workspaces(Path(data_dir))
            if not (ws / ".claude" / "settings.json").exists()
            or (ws / ".claude" / "settings.json").read_text() != expected
        ]
        checks.append(
            (
                "claude seats offline (workspace settings)",
                not bad,
                "installed" if not bad else f"missing in {bad[0]}",
            )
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
    target = args.target.resolve() if args.target else export_dest(incident)
    return 0 if print_checks(preflight(incident, target)) else 1


def cmd_dispatch(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    target = args.target.resolve() if args.target else export_dest(incident)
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
        "checklist_sha256": checklist_sha256(),
        "precedent_exclude": os.environ.get("AUDIT_PRECEDENT_EXCLUDE", ""),
        "nudges": [],
    }
    (run_dir / "task.json").write_text(json.dumps(body, indent=2))
    meta["response"] = _http("POST", f"{meta['desk']}/api/v1/company/chat", body)
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    print(run_dir)
    return 0


def cmd_reset(_args) -> int:
    """Archive every desk memory store so the next run starts with no recall."""
    if (
        subprocess.run(
            ["pgrep", "-f", "opencompany-desktop"], capture_output=True
        ).returncode
        == 0
    ):
        print(
            "stop the desktop app first (it holds the session store open)",
            file=sys.stderr,
        )
        return 1
    data_dir = Path(os.environ["OPENCOMPANY_DATA_DIR"])
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    archive = ARCHIVE_ROOT / f"archive-{stamp}"
    moved = 0
    for rel in DESK_MEMORY:
        src = data_dir / rel.format(company=_company())
        if src.exists():
            dest = archive / rel.format(company=_company())
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.move(str(src), str(dest))
            moved += 1
    if CODEX_HOME.is_dir():
        for item in CODEX_HOME.iterdir():
            if item.name not in {"auth.json", "config.toml"}:
                dest = archive / "codex-home" / item.name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.move(str(item), str(dest))
                moved += 1
    for seat_dir in _claude_seat_dirs():
        dest = archive / "claude-projects" / seat_dir.name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(seat_dir), str(dest))
        moved += 1
    print(f"archived {moved} desk memory stores to {archive}")
    for path in install_seat_sandbox(data_dir):
        print(f"seat sandbox: {path}")
    print(f"launch the desk with CODEX_HOME={CODEX_HOME}")
    return 0


def cmd_restore_target(args) -> int:
    subprocess.run(
        ["git", "-C", str(args.target), "sparse-checkout", "disable"], check=True
    )
    print("answer key restored on disk")
    return 0


def cmd_nudge(args) -> int:
    meta_path = args.run_dir / "run.json"
    meta = json.loads(meta_path.read_text())
    body = {"chat": "audit", "deliverable": "once", "text": args.text}
    response = _http("POST", f"{meta['desk']}/api/v1/company/chat", body)
    meta["nudges"].append(
        {
            "at": dt.datetime.now(dt.UTC).isoformat(),
            "text": args.text,
            "response": response,
        }
    )
    meta_path.write_text(json.dumps(meta, indent=2))
    print(f"nudge #{len(meta['nudges'])} sent")
    return 0


AGENT_MODES = {"headless", "hive", "hive-rs"}


def cmd_collect(args) -> int:
    run_dir: Path = args.run_dir
    meta = json.loads((run_dir / "run.json").read_text())
    target = Path(meta["target"])
    reports = (
        sorted((target / "audit-report").glob("*"))
        if (target / "audit-report").is_dir()
        else []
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
    if data_dir and meta.get("mode") not in AGENT_MODES:
        company_dir = Path(data_dir) / "companies" / meta["company"]
        for name in ("events.jsonl", "usage.jsonl"):
            if (company_dir / name).exists():
                shutil.copy(company_dir / name, run_dir / name)
    meta["collected_at"] = dt.datetime.now(dt.UTC).isoformat()
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    report = next(
        (run_dir / f.name for f in reports if f.suffix == ".html"), None
    ) or next((run_dir / f.name for f in reports if f.suffix in {".md", ".pdf"}), None)
    if report is None and (run_dir / "final-message.md").exists():
        report = run_dir / "final-message.md"  # headless agent never called generate_report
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
        "--run-dir",
        str(run_dir),
    ]
    for flag, name in (
        ("--forge", "forge-rerun.txt"),
        ("--events", "events.jsonl"),
        ("--bridge-log", "bridge.log"),
    ):
        if (run_dir / name).exists():
            cmd += [flag, str(run_dir / name)]
    if meta.get("mode") in AGENT_MODES:
        cmd += ["--transcripts", *[str(t) for t in sorted(run_dir.glob("transcript*.jsonl"))]]
    elif data_dir:
        transcripts = [
            Path(data_dir) / "openhuman" / "workspace" / "session_raw",
            Path(data_dir) / "openhuman" / "workspace" / "artifacts",
            Path(data_dir) / "harness" / meta["company"],
            *_claude_seat_dirs(),
            CODEX_HOME / "sessions",
        ]
        cmd += ["--transcripts", *[str(t) for t in transcripts if t.exists()]]
    graded = subprocess.run(cmd, capture_output=True, text=True)
    score = graded.stdout
    funnel = subprocess.run(
        [sys.executable, str(HERE / "funnel.py"), str(run_dir), "--report", str(report)],
        capture_output=True,
        text=True,
    )
    score += (
        "\n## Funnel\nper-vector stage loss: FUNNEL.md, funnel.json\n"
        if funnel.returncode == 0
        else f"\n## Funnel\nfailed: {funnel.stderr.strip()[-300:]}\n"
    )
    if (run_dir / "events.jsonl").exists():
        timing = subprocess.run(
            [
                sys.executable,
                str(HERE / "timing.py"),
                str(run_dir / "events.jsonl"),
                "--json",
                str(run_dir / "timing.json"),
            ],
            capture_output=True,
            text=True,
        )
        score += f"\n## Time per agent\n{timing.stdout}\noperator nudges: {len(meta.get('nudges', []))}\n"
    if meta.get("mode") in AGENT_MODES:
        calls = ", ".join(f"{k} {v}" for k, v in sorted(meta.get("tool_calls", {}).items()))
        score += (
            f"\n## Run\n{meta['mode']} {meta.get('model')}: {meta.get('duration_minutes')} min, "
            f"{meta.get('num_turns')} turns, exit {meta.get('exit_code')}, "
            f"cost ${meta.get('total_cost_usd')} (plan-billed, list-price estimate)\n"
            f"tool calls: {calls or 'none'}\n"
        )
        if (meta.get("playbook") or {}).get("name") == "judged" and (
                meta.get("judging") or {}).get("line"):
            score += f"judging: {meta['judging']['line']}\n"
    (run_dir / "SCORE.md").write_text(score)
    print(score or graded.stderr)
    return graded.returncode


# --------------------------------------------------------------------------
# Headless control: one Claude Code agent, bridge tools only, no desk
# --------------------------------------------------------------------------

DESK_ENV = Path.home() / "Work" / ".codeguard-desk.env"


def checklist_sha256() -> str:
    return hashlib.sha256(CHECKLIST.read_bytes()).hexdigest()
HEADLESS_PORT = 8910
BACKEND = HERE.parents[1] / "backend"


def _env_file(path: Path) -> dict[str, str]:
    out: dict[str, str] = {}
    if not path.exists():
        return out
    for line in path.read_text().splitlines():
        line = line.strip().removeprefix("export ").strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        out[key.strip()] = value.strip().strip("'\"")
    return out


def precedent_secret() -> str:
    return os.environ.get("PRECEDENT_SERVICE_SECRET") or _env_file(DESK_ENV).get(
        "PRECEDENT_SERVICE_SECRET", ""
    )


def blind_env(incident: dict) -> dict[str, str]:
    """Bridge env that withholds the incident's paths, precedents and lessons."""
    blind = incident.get("blind", {})
    return {
        "AUDIT_MCP_EXCLUDE": ",".join(blind.get("path_exclude", [])),
        "AUDIT_PRECEDENT_EXCLUDE": ",".join(blind.get("precedent_exclude", [])),
        "AUDIT_LESSON_BLOCK": ",".join(exclusion.query_terms(incident)),
    }


def start_bridge(incident: dict, target: Path, port: int, log: Path):
    """A bridge for this incident only: rooted at the export, withholding the
    incident's paths and precedents. Returns (process, env for bridge_call)."""
    secrets = _env_file(DESK_ENV)
    env = {
        **os.environ,
        "AUDIT_MCP_ROOT": str(target),
        "AUDIT_MCP_PORT": str(port),
        "AUDIT_MCP_BEARER": os.environ.get("AUDIT_MCP_BEARER")
        or secrets.get("AUDIT_MCP_BEARER", ""),
        "PRECEDENT_SERVICE_URL": os.environ.get(
            "HACKBENCH_PRECEDENT_URL", "http://127.0.0.1:8002/internal/precedents/match"
        ),
        "PRECEDENT_SERVICE_SECRET": precedent_secret(),
        **blind_env(incident),
    }
    proc = subprocess.Popen(
        [sys.executable, "-m", "mcp_bridge.server"],
        cwd=BACKEND,
        env=env,
        stdout=log.open("w"),
        stderr=subprocess.STDOUT,
    )
    url = f"http://127.0.0.1:{port}/mcp"
    os.environ.update(
        BRIDGE_URL=url,
        AUDIT_MCP_BEARER=env["AUDIT_MCP_BEARER"],
        PRECEDENT_SERVICE_URL=env["PRECEDENT_SERVICE_URL"],
        PRECEDENT_SERVICE_SECRET=env["PRECEDENT_SERVICE_SECRET"],
    )
    for _ in range(50):
        if proc.poll() is not None:
            raise RuntimeError(f"bridge exited: see {log}")
        try:
            bridge_call("list_contracts", {})
            return proc, env
        except Exception:  # noqa: BLE001
            time.sleep(0.2)
    proc.terminate()
    raise RuntimeError(f"bridge did not come up on :{port}; see {log}")


def mcp_config(run_dir: Path, env: dict) -> Path:
    mcp = {
        "mcpServers": {
            "codeguard": {
                "type": "http",
                "url": os.environ["BRIDGE_URL"],
                "headers": {"Authorization": f"Bearer {env['AUDIT_MCP_BEARER']}"},
            }
        }
    }
    path = run_dir / "mcp.json"
    path.write_text(json.dumps(mcp))
    path.chmod(0o600)
    return path


def claude_cmd(model: str, mcp_path: Path, disallowed: tuple[str, ...] = ()) -> list[str]:
    """Claude Code with only the bridge's tools; the brief goes on stdin because
    --tools/--allowedTools/--disallowedTools are variadic."""
    cmd = [
        "claude",
        "-p",
        "--model",
        model,
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        str(mcp_path),
        "--tools",
        "",
        "--allowedTools",
        "mcp__codeguard",
    ]
    if disallowed:
        cmd += ["--disallowedTools", *[f"mcp__codeguard__{t}" for t in disallowed]]
    return cmd


def claude_env(tool_timeout: int) -> dict[str, str]:
    return {
        **os.environ,
        "MCP_TIMEOUT": "60000",
        "MCP_TOOL_TIMEOUT": str(tool_timeout * 1000),
    }


def cmd_headless(args) -> int:
    """Run one Claude Code agent on the export with only the bridge's tools,
    then collect and grade. Same brief as the desk minus delegation."""
    incident = tomllib.loads(args.incident.read_text())
    target = export_dest(incident)
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = RUNS / incident["id"] / f"{stamp}-headless"
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    bridge, env = start_bridge(incident, target, args.port, run_dir / "bridge.log")
    try:
        if not print_checks(preflight(incident, target, desk=False)):
            print("preflight failed — not running", file=sys.stderr)
            return 1
        task = task_text(incident, single=True)
        (run_dir / "task.json").write_text(json.dumps({"text": task}, indent=2))
        cmd = claude_cmd(args.model, mcp_config(run_dir, env))
        meta = {
            "mode": "headless",
            "incident": incident["id"],
            "target": str(target),
            "model": args.model,
            "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
            "checklist_sha256": checklist_sha256(),
            "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
            "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
        }
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        print(run_dir, flush=True)
        child_env = claude_env(args.tool_timeout)
        with (run_dir / "transcript.jsonl").open("w") as out:
            done = subprocess.run(
                cmd,
                input=task,
                text=True,
                cwd=target,
                env=child_env,
                stdout=out,
                stderr=(run_dir / "claude.stderr").open("w"),
                timeout=args.timeout * 60,
            )
        meta["finished_at"] = dt.datetime.now(dt.UTC).isoformat()
        meta["exit_code"] = done.returncode
        meta.update(headless_result(run_dir / "transcript.jsonl"))
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        if meta.get("final_text"):
            (run_dir / "final-message.md").write_text(meta.pop("final_text"))
            (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    finally:
        (run_dir / "mcp.json").unlink(missing_ok=True)
        bridge.terminate()
        bridge.wait()
    args.run_dir = run_dir
    return cmd_collect(args)


FACET_DENIED = (
    "forge_build",
    "forge_test",
    "create_proof_of_code_and_test",
    "generate_report",
    "verify_finding",
)


def cmd_hive(args) -> int:
    """Round one: one blind reviewer per facet, in parallel, read-only tools. Round
    two: a refuter gets every facet's notes, challenges them, proves and reports."""
    incident = tomllib.loads(args.incident.read_text())
    target = export_dest(incident)
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = RUNS / incident["id"] / f"{stamp}-hive"
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    bridge, env = start_bridge(incident, target, args.port, run_dir / "bridge.log")
    running: list = []
    try:
        if not print_checks(preflight(incident, target, desk=False)):
            print("preflight failed — not running", file=sys.stderr)
            return 1
        mcp_path = mcp_config(run_dir, env)
        child_env = claude_env(args.tool_timeout)
        meta = {
            "mode": "hive",
            "incident": incident["id"],
            "target": str(target),
            "model": args.model,
            "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
            "checklist_sha256": checklist_sha256(),
            "facets_sha256": hashlib.sha256(FACETS.read_bytes()).hexdigest(),
            "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
            "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
        }
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        print(run_dir, flush=True)

        meta["facet_model"] = args.facet_model or args.model
        started = time.monotonic()
        chosen = [] if args.notes_from else [
            f for f in facets() if not args.only or f["id"] in args.only
        ]
        for facet in chosen:
            brief = facet_text(incident, facet)
            transcript = run_dir / f"transcript-{facet['id']}.jsonl"
            proc = subprocess.Popen(
                claude_cmd(meta["facet_model"], mcp_path, FACET_DENIED),
                stdin=subprocess.PIPE,
                stdout=transcript.open("w"),
                stderr=(run_dir / f"claude-{facet['id']}.stderr").open("w"),
                text=True,
                cwd=target,
                env=child_env,
            )
            proc.stdin.write(brief)
            proc.stdin.close()
            running.append((facet, proc, transcript))
        deadline = started + args.facet_timeout * 60
        notes, meta["facets"] = [], {}
        for facet, proc, transcript in running:
            try:
                proc.wait(timeout=max(deadline - time.monotonic(), 1))
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            result = headless_result(transcript)
            text = result.pop("final_text") or "(no notes: the reviewer did not finish)"
            meta["facets"][facet["id"]] = {**result, "exit_code": proc.returncode}
            notes.append(f"### Reviewer: {facet['name']} (classes {facet['classes']})\n\n{text.strip()}")
        meta["facet_round_minutes"] = round((time.monotonic() - started) / 60, 1)
        hive = (
            (args.notes_from / "hive.md").read_text() if args.notes_from else "\n\n".join(notes)
        )
        meta["notes_from"] = str(args.notes_from or "")
        (run_dir / "hive.md").write_text(hive)
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        if args.only:
            print(f"facet notes: {run_dir / 'hive.md'}")
            return 0

        task = refute_text(incident, hive)
        (run_dir / "task.json").write_text(json.dumps({"text": task}, indent=2))
        with (
            (run_dir / "transcript.jsonl").open("w") as out,
            (run_dir / "claude.stderr").open("w") as err,
        ):
            try:
                exit_code = subprocess.run(
                    claude_cmd(args.model, mcp_path),
                    input=task,
                    text=True,
                    cwd=target,
                    env=child_env,
                    stdout=out,
                    stderr=err,
                    timeout=args.timeout * 60,
                ).returncode
            except subprocess.TimeoutExpired:
                exit_code = "timeout"
        refuter = headless_result(run_dir / "transcript.jsonl")
        if refuter.get("final_text"):
            (run_dir / "final-message.md").write_text(refuter.pop("final_text"))
        refuter.pop("final_text", None)
        meta["refuter"] = {**refuter, "exit_code": exit_code}
        meta["exit_code"] = exit_code
        meta["finished_at"] = dt.datetime.now(dt.UTC).isoformat()
        meta["duration_minutes"] = round((time.monotonic() - started) / 60, 1)
        costs = [f.get("total_cost_usd") or 0 for f in meta["facets"].values()]
        meta["total_cost_usd"] = round(sum(costs) + (refuter.get("total_cost_usd") or 0), 2)
        meta["num_turns"] = sum(f.get("num_turns") or 0 for f in meta["facets"].values()) + (
            refuter.get("num_turns") or 0
        )
        calls: dict[str, int] = {}
        for part in [*meta["facets"].values(), refuter]:
            for k, v in part.get("tool_calls", {}).items():
                calls[k] = calls.get(k, 0) + v
        meta["tool_calls"] = calls
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    finally:
        for _, proc, _ in running:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
        (run_dir / "mcp.json").unlink(missing_ok=True)
        bridge.terminate()
        bridge.wait()
    args.run_dir = run_dir
    return cmd_collect(args)


def headless_result(transcript: Path) -> dict:
    """Wall time, turns, cost and per-tool call counts from stream-json."""
    calls: dict[str, int] = {}
    result: dict = {}
    for line in transcript.read_text().splitlines():
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if row.get("type") == "assistant":
            for block in row.get("message", {}).get("content", []):
                if block.get("type") == "tool_use":
                    calls[block["name"]] = calls.get(block["name"], 0) + 1
        elif row.get("type") == "result":
            result = row
    return {
        "tool_calls": calls,
        "num_turns": result.get("num_turns"),
        "duration_minutes": round(result.get("duration_ms", 0) / 60000, 1),
        "total_cost_usd": result.get("total_cost_usd"),
        "is_error": result.get("is_error"),
        "final_text": result.get("result", ""),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("preflight", "dispatch"):
        p = sub.add_parser(name)
        p.add_argument("incident", type=Path)
        p.add_argument(
            "--target", type=Path, help="default: the incident's export dest"
        )
        if name == "dispatch":
            p.add_argument("--dry-run", action="store_true")
    sub.add_parser("reset")
    p = sub.add_parser("export")
    p.add_argument("incident", type=Path)
    p = sub.add_parser("restore-target")
    p.add_argument("--target", type=Path, required=True)
    p = sub.add_parser("nudge")
    p.add_argument("run_dir", type=Path)
    p.add_argument("text")
    p = sub.add_parser("collect")
    p.add_argument("run_dir", type=Path)
    p = sub.add_parser("headless", help="single Claude agent, bridge tools only")
    p.add_argument("incident", type=Path)
    p.add_argument("--model", default="opus")
    p.add_argument("--port", type=int, default=HEADLESS_PORT)
    p.add_argument("--timeout", type=int, default=90, help="minutes")
    p.add_argument("--tool-timeout", type=int, default=600, help="seconds per MCP call")
    p = sub.add_parser("hive", help="blind facet reviewers, then a refuter")
    p.add_argument("incident", type=Path)
    p.add_argument("--model", default="opus")
    p.add_argument("--port", type=int, default=HEADLESS_PORT)
    p.add_argument("--facet-timeout", type=int, default=15, help="minutes for round one")
    p.add_argument("--facet-model", help="model for round one (default: --model)")
    p.add_argument("--only", nargs="+", help="run only these facets, no refuter, no grading")
    p.add_argument("--notes-from", type=Path, help="skip round one; reuse this run's hive.md")
    p.add_argument("--timeout", type=int, default=30, help="minutes for the refuter")
    p.add_argument("--tool-timeout", type=int, default=600, help="seconds per MCP call")
    args = ap.parse_args()
    return {
        "preflight": cmd_preflight,
        "dispatch": cmd_dispatch,
        "reset": cmd_reset,
        "export": cmd_export,
        "restore-target": cmd_restore_target,
        "nudge": cmd_nudge,
        "collect": cmd_collect,
        "headless": cmd_headless,
        "hive": cmd_hive,
    }[args.cmd](args)


if __name__ == "__main__":
    raise SystemExit(main())
