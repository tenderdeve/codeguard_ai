#!/usr/bin/env python3
"""Run a hack-bench incident through the Rust hive harness (`hive run`).

    hive_rs.py <incident.toml> [--port 8921] [--skeptic] [--coverage] [--grade-partial]
    hive_rs.py <incident.toml> --judged [--falsify] [--appeal] [--judge] [--effort LEVEL] [...]
    hive_rs.py <incident.toml> --solo [--matrix | --matrix-only] [--grade-partial]
    hive_rs.py <incident.toml> [--judged ... | --solo] --dry-run   # hive validate + dry-run, no agents
    hive_rs.py replay <run-dir> --from <phase> [--playbook p] [--grade-partial] [--dry-run]

The playbook is hive_pack/audit.toml (arm A), hive_pack/audit-judged.toml with
--judged, or hive_pack/audit-solo.toml (one opus seat) with --solo, run as
committed. --matrix adds three matrix workers (guard, exit, actor) before the solo
auditor, a gap ledger and an accounting check on the report; --matrix-only runs
the matrix workers alone and is not graded (funnel only). --effort LEVEL runs a
copy of the judged playbook (and its cards) in the run directory whose reviewer
seats ask Claude Code for that reasoning effort (`_meta.claudeCode.options.effort`). Run-time values (bridge URL and a per-run bearer, the
facet briefs and cross-review peers per seat, the refuter rules, the flags) go to
the harness in a 0600 var file in the run directory, deleted when the run ends. The harness writes its own run into
<run-dir>/hive/; this script maps it to what `run.py collect` grades.

`replay` starts a new run from a finished one: `hive replay` reuses the parent's
phases before --from and plays the rest with --playbook (default: the parent's).
The harness refuses vars that differ from the parent's, so the replay reuses the
parent's var values, bridge port and bridge bearer (kept 0600 in bridge.bearer).
Held-out incidents are refused; guards and the bridge use the current
incidents/<id>.toml. The export is rebuilt; once preflight passes, the parent's
proofs are copied back into it when --from comes after the first phase that
writes proofs.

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
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from urllib.parse import urlparse

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import funnel  # noqa: E402
import run as hb  # noqa: E402
from mcp_bridge import function_matrix, server  # noqa: E402

PACK = HERE / "hive_pack"
PLAYBOOKS = {"base": PACK / "audit.toml", "judged": PACK / "audit-judged.toml",
             "solo": PACK / "audit-solo.toml"}
PLAYBOOK = PLAYBOOKS["base"]
FLAGS = ("skeptic", "coverage")
JUDGED_FLAGS = ("falsify", "appeal", "judge")
EFFORTS = ("low", "medium", "high", "xhigh", "max")
REVIEWER_OPTIONS = "[roles.reviewer.meta.claudeCode.options]\n"
ATTRIBUTION = re.compile(r"<!--.*?-->", re.DOTALL)
VERSION = re.compile(r"^hive \S+ \(([0-9a-f]{7,40})(-dirty)?\)\s*$")
ROOM_NOTES = "(the notes, cross-review and proofs are in the room)"
REDACTED = "[REDACTED]"
NULL_META = '"strict-mcp-config":null'
DEFAULT_PORT = 8921
BEARER_FILE = "bridge.bearer"
REPLAY_OUT = "replay-out"
PROOFS = Path("test") / "auditagent" / "proof-of-code"
STOP_GRACE = 120
SECRET_SUFFIXES = ("_API_KEY", "_SECRET", "_TOKEN", "_BEARER")
INVENTORY_FILE = "inventory.txt"
INVENTORY_CHARS = 12000
INVENTORY_MORE = "... more rows: call function_matrix on each in-scope file"
NOT_SCOPE_DIRS = {"test", "tests", "mock", "mocks", "script", "scripts", "interface",
                  "interfaces", "lib", "node_modules"}
PULLS_IN = {"transferFrom", "safeTransferFrom"}
MATRIX_SEATS = {"guard": "GX", "exit": "EX", "actor": "AX"}
GAP_ID = re.compile(r"(?:GX|EX|AX)-\d+")
GAP_LINE = re.compile(rf"^\s*[-*]\s*({GAP_ID.pattern})\s*\|", re.MULTILINE)
MATRIX_PROMPTS = ("matrix", "matrix_sweep", "gaps", "report_ledger", "fix")
MATRIX_AUDIT = """

The matrix workers posted their matrices and numbered gaps (GX-, EX-, AX-) to the
room. Call room_read with since=0 (page by page until it says END) and work every gap
this turn into FOUND, LEADS or CHECKED-SOUND, each line naming the gap id and the
path:line you read."""
MIN_FILLED = 0.9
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


def playbook_flags(judged: bool) -> tuple[str, ...]:
    return FLAGS + JUDGED_FLAGS + ("arbiter",) if judged else FLAGS


def with_arbiter(enabled: set[str] | frozenset[str]) -> set[str]:
    """`enabled` plus arbiter (the judge seat) when appeal or judge needs it."""
    return set(enabled) | ({"arbiter"} if {"appeal", "judge"} & set(enabled) else set())


def run_vars(incident: dict, bridge_url: str, bearer: str,
             enabled: set[str] | frozenset[str] = frozenset(), judged: bool = False) -> dict:
    """Everything the playbook takes at run time, as the var file holds it."""
    facets = hb.facets()
    ids = [f["id"] for f in facets]
    enabled = with_arbiter(enabled) if judged else set(enabled)
    return {
        "bridge_url": bridge_url,
        "bridge_bearer": bearer,
        "refute": hb.refute_text(incident, ROOM_NOTES),
        "facet": {f["id"]: hb.facet_text(incident, f) for f in facets},
        "peers": {i: ", ".join(o for o in ids if o != i) for i in ids},
        **{flag: "on" if flag in enabled else "off" for flag in playbook_flags(judged)},
    }


def solo_vars(incident: dict, bridge_url: str, bearer: str, matrix: str | None = None,
              inventory_text: str = "", rows: int = 0) -> dict:
    """The solo var file; `matrix` "full" or "only" adds the matrix flags and the
    row inventory."""
    values = {"bridge_url": bridge_url, "bridge_bearer": bearer,
              "task": hb.task_text(incident, single=True)}
    if matrix:
        values.update(
            matrices="on",
            matrix="on" if matrix == "full" else "off",
            matrix_only="on" if matrix == "only" else "off",
            scope=(f"Protocol: {incident['task']['protocol']}. Scope: "
                   f"{incident['task']['scope']}. Out of scope: "
                   f"{incident['task']['out_of_scope']}."),
            inventory=inventory_text,
            inventory_rows=str(rows),
            matrix_audit=MATRIX_AUDIT if matrix == "full" else "",
        )
    return values


def scope_files(incident: dict, sources: list[tuple[str, str]]) -> list[str]:
    """Solidity files under the directories the brief's scope names, minus those its
    out-of-scope line names and test, mock, script, interface and library dirs."""
    task = incident["task"]
    dirs = re.compile(r"[\w.-]+(?:/[\w.-]+)*/")
    inside = dirs.findall(task["scope"])
    outside = dirs.findall(task["out_of_scope"])
    return [
        rel for rel, _ in sources
        if any(rel.startswith(d) for d in inside)
        and not any(rel.startswith(d) for d in outside)
        and not NOT_SCOPE_DIRS & set(rel.split("/")[:-1])
    ]


def scope_rows(incident: dict, target: Path) -> list[tuple[str, function_matrix.Row]]:
    """(contract, row) for every state-changing function of the in-scope contracts
    of `target`, read through the bridge's withheld-path rules."""
    saved = {k: os.environ.get(k) for k in ("AUDIT_MCP_ROOT", "AUDIT_MCP_EXCLUDE")}
    os.environ["AUDIT_MCP_ROOT"] = str(target)
    os.environ["AUDIT_MCP_EXCLUDE"] = ",".join(incident.get("blind", {}).get("path_exclude", []))
    try:
        sources = server._solidity_sources() if target.is_dir() else []
        out = []
        for rel in scope_files(incident, sources):
            try:
                found = function_matrix.rows(lambda: sources, rel)
            except LookupError:
                continue
            out += [(contract, row) for contract, rows in found.items() for row in rows]
        return out
    finally:
        for key, value in saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def inventory(incident: dict, target: Path) -> tuple[str, int]:
    """(text, row count): one line per in-scope state-changing function, then the
    in-edge seeds (payable, or pulling tokens in) and the actor seeds (modifiers and
    caller checks), capped at INVENTORY_CHARS."""
    rows = scope_rows(incident, target)
    lines, in_edges, actors = [], [], {}
    for contract, row in rows:
        fn = row.fn
        where = f"{contract}.{function_matrix.label(fn)}"
        mods = [re.sub(r"\s+", "", m + a) for m, a in fn.modifiers]
        lines.append(f"{where} | {', '.join(mods) or '-'} | {fn.rel}:{fn.line}")
        pulls = sorted(PULLS_IN & row.reached - {fn.name})
        if fn.mutability == "payable" or pulls:
            how = ["payable"] * (fn.mutability == "payable") + [f"calls {p}" for p in pulls]
            in_edges.append(f"{where} | {fn.rel}:{fn.line} | {', '.join(how)}")
        for m in mods:
            actors.setdefault(f"modifier {m}", None)
        for g in row.guards:
            if "msg.sender" in g:
                actors.setdefault(f"caller check `{g}`", None)
    seeds = ["IN-EDGE SEEDS (payable, or pulling tokens in):", *(in_edges or ["none"]),
             "ACTOR SEEDS (modifiers and caller checks):", *(list(actors) or ["none"])]
    head = f"ROWS ({len(lines)}): Contract.function(signature) | modifiers | file:line"
    room = INVENTORY_CHARS - len("\n".join([head, *seeds, INVENTORY_MORE])) - 1
    shown = []
    for line in lines:
        room -= len(line) + 1
        if room < 0:
            shown.append(INVENTORY_MORE)
            break
        shown.append(line)
    return "\n".join([head, *shown, *seeds]), len(lines)


def brief_text(incident: dict, name: str = "base", matrix: str | None = None) -> str:
    if name == "solo" and matrix == "only":
        return (f"Audit {incident['task']['protocol']}: three matrix workers fill a guard, "
                "an exit and an actor matrix from the code; no report.")
    if name == "solo" and matrix:
        return (f"Audit {incident['task']['protocol']}: three matrix workers fill a guard, "
                "an exit and an actor matrix from the code, then one auditor covers the whole "
                "audit checklist, works every matrix gap, challenges its own notes, then "
                "proofs, then report.")
    if name == "solo":
        return (f"Audit {incident['task']['protocol']}: one auditor covers the whole audit "
                "checklist, challenges its own notes, then proofs, then report.")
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


def git_out(repo: Path, *cmd: str) -> str | None:
    """Stripped stdout of `git -C repo cmd...`, or None when git fails."""
    try:
        return subprocess.run(["git", "-C", str(repo), *cmd], capture_output=True, text=True,
                              check=True).stdout.strip()
    except (subprocess.CalledProcessError, OSError):
        return None


def checkout_state(repo: Path) -> tuple[str | None, bool | None]:
    """(HEAD commit, tracked files modified) of a checkout."""
    status = git_out(repo, "status", "--porcelain", "--untracked-files=no")
    return resolve_rev("HEAD", repo), None if status is None else bool(status)


def codeguard_info(repo: Path = HERE) -> dict:
    """The CodeGuard commit the bench runs from."""
    rev, dirty = checkout_state(repo)
    return {"rev": rev, "dirty": dirty}


def playbook_pins(playbook: Path, pack: Path = PACK) -> dict:
    return {
        "sha256": sha256(playbook.read_bytes()),
        "pack_sha256": pack_sha256(pack),
        "cards_sha256": pack_sha256(pack / "cards"),
    }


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
    return git_out(harness, "rev-parse", "--verify", "--quiet", f"{rev}^{{commit}}") or None


def harness_info(harness: Path | None = None, binary: Path | None = None) -> dict:
    """The harness this run uses: checkout state and what the binary was built from."""
    harness = harness or harness_dir()
    binary = binary or hive_bin()
    rev, dirty = checkout_state(harness)
    built = hive_version(binary)
    return {
        "checkout": str(harness),
        "rev": rev,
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


def dry_run_text(var_file: Path, brief: str, binary: Path | None = None,
                 playbook: Path = PLAYBOOK) -> tuple[int, str]:
    """`hive dry-run` of the committed playbook with this run's var file."""
    done = subprocess.run(
        [str(binary or hive_bin()), "dry-run", str(playbook), "--var-file", str(var_file),
         "--brief", brief],
        capture_output=True, text=True, check=False, env=scrubbed_env(),
    )
    return done.returncode, done.stdout + done.stderr


def matrix_wording(playbook: Path = PLAYBOOKS["solo"], pack: Path = PACK) -> str:
    """What the matrix seats and the gap accounting are told, as we author it."""
    pb = tomllib.loads(playbook.read_text())
    seat_vars = [v for seat in pb.get("seats") or [] for v in (seat.get("vars") or {}).values()]
    return "\n".join([*(pb["prompts"][k] for k in MATRIX_PROMPTS), *seat_vars, MATRIX_AUDIT,
                      card_text(pack / "cards" / "matrix.md")])


def phrase_echoes(incidents: list[dict], text: str) -> list[str]:
    """`incident vector-id` for every grader phrase of two or more words, of any
    incident, that `text` repeats; the phrase itself is never named."""
    text = " ".join(text.lower().split())
    return sorted({
        f"{i['id']} {v['id']}"
        for i in incidents
        for v in i["vectors"]
        for phrase in v.get("mechanism_any", [])
        if len(phrase.split()) >= 2 and " ".join(phrase.lower().split()) in text
    })


def pack_checks(incident: dict, harness: dict, rendered: str, secret_values: list[str] = (),
                playbook: Path = PLAYBOOK, name: str = "base", matrix: str | None = None,
                derived: str = "") -> list[tuple[str, bool, str]]:
    """Leak guards on the playbook, the brief, the cards and the rendered prompts;
    the binary, its pin and the null meta it sends. Lines of `derived` (text read
    off the target's code, not text we author) are left out of the rendered prompts
    before they are scanned."""
    incidents = hb.all_incidents()
    for value in secret_values:
        if value:
            rendered = rendered.replace(value, REDACTED)
    skip = {ln.strip() for ln in derived.splitlines() if ln.strip()}
    rendered = "\n".join(ln for ln in rendered.splitlines() if ln.strip() not in skip)
    texts = {
        "playbook and brief": (playbook.read_text() + "\n" + brief_text(incident, name, matrix),
                               frozenset()),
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
    if name == "solo":
        echoes = phrase_echoes(incidents, matrix_wording(playbook))
        checks.append(("matrix wording repeats no multi-word grader phrase of any incident",
                       not echoes, "; ".join(echoes) or "clean"))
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


def model_ids(acp_log: Path) -> list[str]:
    """Concrete model ids the agent reported using (prompt results' quota usage)."""
    found: set[str] = set()
    for line in acp_log.read_text(errors="replace").splitlines():
        try:
            result = json.loads(line).get("result")
        except (json.JSONDecodeError, AttributeError):
            continue
        if not isinstance(result, dict):
            continue
        usage = ((result.get("_meta") or {}).get("quota") or {}).get("model_usage") or []
        found |= {u["model"] for u in usage if isinstance(u, dict) and u.get("model")}
    return sorted(found)


def budget_hit(acp_log: Path) -> bool:
    """Whether a prompt ended with Claude Code's budget error (maxBudgetUsd)."""
    for line in acp_log.read_text(errors="replace").splitlines():
        try:
            error = json.loads(line).get("error")
        except (json.JSONDecodeError, AttributeError):
            continue
        if isinstance(error, dict) and "budget" in json.dumps(error).lower():
            return True
    return False


RANK_ORDER = ("critical", "high", "medium", "low", "informational")


def judging_summary(ledger: list[dict], room: list[dict]) -> dict:
    """What the judging rules did in one run, from the ledger's history/marks and
    the room's checked objections."""
    objections = [r for r in room if r.get("kind") == "object"]
    steps = [s for e in ledger for s in e.get("history") or []]
    marks = [m for e in ledger for m in e.get("marks") or []]
    concessions = [r["concession"] for r in room if r.get("concession")]
    rulings = [s for s in steps if s.get("event") == "ruling"]
    appeal_phases = {s.get("phase") for s in steps if s.get("event") == "appeal"}
    appeal_rulings = [s for s in rulings if s.get("phase") in appeal_phases]
    judge_rulings = [s for s in rulings if s.get("phase") not in appeal_phases]
    falsified = [s.get("outcome") for s in steps if s.get("event") == "falsified"]
    checked = [(bool(r["evidence"].get("ok")), r["evidence"].get("notes") or [])
               for r in objections if r.get("evidence")]
    checked += [(bool(s.get("evidence_ok")), s.get("notes") or []) for s in steps
                if s.get("event") in ("appeal", "falsify", "ruling")]
    ok = sum(passed for passed, _ in checked)
    summary = {
        "objections": {
            "total": len(objections),
            "evidence_ok": sum(bool((r.get("evidence") or {}).get("ok")) for r in objections),
            "pile_on": sum(bool(r.get("pile_on")) for r in objections),
        },
        "concessions": {
            "evidenced": sum(bool(c.get("evidenced")) for c in concessions),
            "unevidenced": sum(not c.get("evidenced") for c in concessions),
        },
        "conceded_without_evidence": marks.count("conceded_without_evidence"),
        "rank_restored": sum(s.get("event") == "restored" for s in steps),
        "appeals": {
            "filed": sum(s.get("event") == "appeal" for s in steps),
            "rulings": len(appeal_rulings),
            "applied": sum(bool(s.get("applied")) for s in appeal_rulings),
        },
        "rulings": {
            "total": len(judge_rulings),
            "applied": sum(bool(s.get("applied")) for s in judge_rulings),
            "advisory": sum(bool(s.get("advisory")) for s in judge_rulings),
        },
        "falsify": {k: falsified.count(k) for k in ("held", "broken", "unclear")},
        "evidence": {
            "checked": len(checked),
            "ok": ok,
            "quote_exists_failures": sum(
                any(str(n).startswith("quote_exists:") for n in notes) for _, notes in checked),
            "no_checked_quote": sum(
                any("quote_required: no checked quote" in str(n) for n in notes)
                for _, notes in checked),
            "pass_rate": round(ok / len(checked), 2) if checked else None,
        },
        "ranks_outside_order": sum(
            1 for r in room
            if r.get("rank") is not None and str(r["rank"]).strip().lower() not in RANK_ORDER),
    }
    summary["line"] = judging_line(summary)
    return summary


def judging_line(s: dict) -> str:
    o, c, a, r, f, e = (s[k] for k in ("objections", "concessions", "appeals", "rulings",
                                       "falsify", "evidence"))
    rate = f"{e['pass_rate']:.0%}" if e["pass_rate"] is not None else "n/a"
    return (
        f"objections {o['total']} ({o['evidence_ok']} evidenced, {o['pile_on']} pile-on); "
        f"concessions {c['evidenced']} evidenced / {c['unevidenced']} not; "
        f"rank restored {s['rank_restored']}; appeals {a['filed']} ({a['applied']} applied); "
        f"rulings {r['total']} ({r['applied']} applied); falsify held {f['held']} "
        f"broken {f['broken']} unclear {f['unclear']}; evidence ok {e['ok']} of "
        f"{e['checked']} ({rate}); quote_exists failed {e['quote_exists_failures']}; "
        f"no checked quote {e['no_checked_quote']}; "
        f"ranks outside order {s['ranks_outside_order']}"
    )


def inventory_parts(text: str) -> dict[str, list[str]]:
    """Row keys per matrix from an inventory: `Contract.function(signature)` for the
    guard and exit matrices, the seed label for the actor matrix."""
    parts: dict[str, list[str]] = {"guard": [], "exit": [], "actor": []}
    part = None
    for line in text.splitlines():
        if line.startswith(("ROWS (", "IN-EDGE SEEDS", "ACTOR SEEDS")):
            part = {"R": "guard", "I": "exit", "A": "actor"}[line[0]]
        elif part == "actor" and line != "none":
            parts[part].append(line.removeprefix("modifier ").split("(", 1)[0]
                               if line.startswith("modifier ")
                               else line.removeprefix("caller check ").strip("`"))
        elif part and line not in ("none", INVENTORY_MORE):
            parts[part].append(line.split(" | ", 1)[0])
    return parts


def accounting(report: str, ids: list[str]) -> dict[str, int]:
    """How the report accounts for each gap id: the last line naming it after the
    first LEDGER ACCOUNTING heading."""
    section = report.split("LEDGER ACCOUNTING", 1)[1] if "LEDGER ACCOUNTING" in report else ""
    out = {"finding": 0, "tier": 0, "rejected": 0, "missing": 0}
    for gap in ids:
        line = next((ln for ln in reversed(section.splitlines())
                     if re.search(rf"(?<![\w-]){re.escape(gap)}(?![\w-])", ln)), "")
        verdict = line.split("->", 1)[1] if "->" in line else ""
        if "REJECTED" in verdict:
            out["rejected"] += 1
        elif "trust tier" in verdict.lower():
            out["tier"] += 1
        elif re.search(r"\b[CHMLI]-\d+\b", verdict):
            out["finding"] += 1
        else:
            out["missing"] += 1
    return out


def row_posted(key: str, body: str, seat: str) -> bool:
    """Whether `body` has a row for `key`: a bullet line starting with it for the
    guard and exit matrices, a mention for the actor matrix."""
    if seat == "actor":
        return key in body
    return re.search(rf"^\s*[-*]\s*{re.escape(key)}(?!\w)", body, re.MULTILINE) is not None


def matrix_summary(run_dir: Path, room: list[dict], calls: dict[str, int],
                   hive_dir: Path | None = None) -> dict:
    """Rows filled and gaps posted per matrix, gaps ledgered and accounted for, and
    whether the matrices ran well enough for the run to count."""
    hive_dir = hive_dir or run_dir / "hive"
    parts = inventory_parts((run_dir / INVENTORY_FILE).read_text())
    posts = {seat: "\n".join(r.get("body") or "" for r in room
                             if r.get("kind") == "post" and r.get("seat") == seat)
             for seat in MATRIX_SEATS}
    out: dict = {"matrices": {}}
    posted: list[str] = []
    for seat, prefix in MATRIX_SEATS.items():
        body = posts[seat]
        gaps = sorted({g for g in GAP_LINE.findall(body) if g.startswith(prefix)})
        posted += gaps
        cells = "\n".join(ln for ln in body.splitlines() if not GAP_LINE.match(ln))
        out["matrices"][seat] = {
            "rows_expected": len(parts[seat]),
            "rows_filled": sum(1 for key in parts[seat] if row_posted(key, body, seat)),
            "absent_cells": len(re.findall(r"\bABSENT\b", cells)),
            "gaps_posted": len(gaps),
        }
    ledger = funnel.load_ledger(run_dir)
    ledgered = [str(e["id"]) for e in ledger or [] if GAP_ID.fullmatch(str(e.get("id")))]
    report = run_dir / "final-message.md"
    events = hive_dir / "events.jsonl"
    checks = [json.loads(ln) for ln in events.read_text().splitlines() if ln.strip()] \
        if events.exists() else []
    checks = [e for e in checks if e.get("event") in ("check", "recheck")]
    out.update(
        gaps_posted=len(posted),
        gaps_ledgered=len(ledgered) if ledger is not None else None,
        accounted=accounting(report.read_text(), ledgered)
        if ledger is not None and report.exists() else None,
        check_gaps_left=len((checks[-1].get("fields") or {}).get("gaps") or [])
        if checks else None,
        function_matrix_calls=sum(n for k, n in calls.items() if k.endswith("function_matrix")),
    )
    problems = []
    guard = out["matrices"]["guard"]
    if guard["rows_expected"] == 0:
        problems.append("inventory has no rows")
    elif guard["rows_filled"] < MIN_FILLED * guard["rows_expected"]:
        problems.append(f"guard matrix filled {guard['rows_filled']} of "
                        f"{guard['rows_expected']} inventory rows")
    if ledger is not None and len(ledgered) < MIN_FILLED * len(posted):
        problems.append(f"clerk ledgered {len(ledgered)} of {len(posted)} posted gaps")
    out["harness_failure"] = problems
    out["valid"] = not problems
    return out


def map_run(run_dir: Path, meta: dict, hive_dir: Path | None = None) -> dict:
    """Lay a Rust run directory (<run_dir>/hive) out the way `run.py collect` and
    grade.py read a Python hive run, and fold its run.json into `meta`."""
    hive_dir = hive_dir or run_dir / "hive"
    rs = json.loads((hive_dir / "run.json").read_text()) if (hive_dir / "run.json").exists() else {}
    calls: dict[str, int] = {}
    models: dict[str, list[str]] = {}
    budget = False
    for log in sorted(hive_dir.glob("acp-*.jsonl")):
        seat = log.stem.removeprefix("acp-")
        shutil.copy(log, run_dir / f"transcript-{seat}.jsonl")
        for k, v in tool_calls(log).items():
            calls[k] = calls.get(k, 0) + v
        models[seat] = model_ids(log)
        budget = budget or budget_hit(log)
    reviewers = {name for name, s in (rs.get("seats") or {}).items() if s.get("role") == "reviewer"}
    room = hive_dir / "room.jsonl"
    rows: list[dict] = []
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
    total = rs.get("total_cost_usd") or 0
    if "seed_cost_usd" in meta:
        meta["cumulative_cost_usd"] = round(total, 2)
    meta.update(
        harness=harness,
        playbook=playbook,
        stop_reason=rs.get("stop_reason"),
        error=rs.get("error"),
        duration_minutes=round(duration / 60, 1) if duration is not None else None,
        total_cost_usd=round(total - (meta.get("seed_cost_usd") or 0), 2),
        num_turns=sum(s.get("turns") or 0 for s in seats.values()),
        per_seat={
            n: {k: s.get(k) for k in ("role", "model", "turns", "timeouts", "wrap_ups",
                                      "errors", "refusal_retries", "cost_usd", "alive")}
            for n, s in seats.items()
        },
        interaction=(rs.get("room") or {}).get("interaction"),
        tool_calls=calls,
        models=models,
        budget_hit=budget,
        finished_at=rs.get("ended_at"),
    )
    if playbook.get("name") == "judged":
        meta["judging"] = judging_summary(funnel.load_ledger(run_dir) or [], rows)
    if (run_dir / INVENTORY_FILE).exists():
        meta["matrix"] = matrix_summary(run_dir, rows, calls, hive_dir)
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


def effort_playbook(playbook: Path, effort: str, into: Path) -> Path:
    """A copy of `playbook` in `into`, beside a copy of its cards, whose reviewer
    seats run at reasoning effort `effort`."""
    text = playbook.read_text()
    if text.count(REVIEWER_OPTIONS) != 1:
        raise ValueError(f"{playbook.name}: no single {REVIEWER_OPTIONS.strip()} table")
    shutil.copytree(playbook.parent / "cards", into / "cards")
    out = into / playbook.name
    out.write_text(text.replace(REVIEWER_OPTIONS, f'{REVIEWER_OPTIONS}effort = "{effort}"\n'))
    return out


def arm_vars(name: str, incident: dict, bridge_url: str, bearer: str,
             enabled: set[str], matrix: str | None = None,
             inv: tuple[str, int] = ("", 0)) -> dict:
    if name == "solo":
        return solo_vars(incident, bridge_url, bearer, matrix, *inv)
    return run_vars(incident, bridge_url, bearer, enabled, name == "judged")


def matrix_mode(values: dict) -> str | None:
    """"only", "full" or None, from a var file's flags."""
    if values.get("matrix_only") == "on":
        return "only"
    return "full" if values.get("matrix") == "on" else None


def dry_run(incident: dict, enabled: set[str], name: str = "base",
            effort: str | None = None, matrix: str | None = None) -> int:
    playbook = PLAYBOOKS[name]
    inv = inventory(incident, hb.export_dest(incident)) if matrix else ("", 0)
    if matrix:
        print(f"inventory: {inv[1]} rows, {len(inv[0])} chars", flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        if effort:
            playbook = effort_playbook(playbook, effort, Path(tmp) / "pack")
        var_file = Path(tmp) / "vars.json"
        write_private(var_file, json.dumps(arm_vars(name, incident, "http://127.0.0.1:1/mcp",
                                                    REDACTED, enabled, matrix, inv)))
        hive = str(hive_bin())
        code = subprocess.run([hive, "validate", str(playbook), "--var-file", str(var_file)],
                              check=False).returncode
        return code or subprocess.run(
            [hive, "dry-run", str(playbook), "--var-file", str(var_file),
             "--brief", brief_text(incident, name, matrix)], check=False).returncode


def launch(args, *, incident: dict, target: Path, run_dir: Path, playbook: Path, name: str,
           values_for, command, prepare=dict, replayed: bool = False) -> int:
    """Bridge, var file, preflight, the hive process, cleanup, then map and grade.
    `values_for(bridge_url, bearer)` builds the vars; `command(var_file)` the argv
    after the hive binary; `prepare()` runs once preflight passed and returns
    run.json fields."""
    harness = harness_info()
    var_file = run_dir / "vars.json"
    previous = {s: signal.signal(s, _stop) for s in (signal.SIGTERM, signal.SIGHUP)}
    proc = bridge = None
    meta: dict = {}
    interrupted: str | None = None
    exit_code: int | str = "not started"
    try:
        try:
            bridge, env = hb.start_bridge(incident, target, args.port, run_dir / "bridge.log")
            bearer = env["AUDIT_MCP_BEARER"]
            write_private(run_dir / BEARER_FILE, bearer)
            values = values_for(os.environ["BRIDGE_URL"], bearer)
            write_private(var_file, json.dumps(values))
            redacted = json.dumps({**values, "bridge_bearer": REDACTED}, indent=2)
            (run_dir / "vars.redacted.json").write_text(redacted)
            matrix = matrix_mode(values)
            code, rendered = dry_run_text(var_file, brief_text(incident, name, matrix),
                                          playbook=playbook)
            checks = hb.preflight(incident, target, desk=False)
            checks.append(("hive dry-run of the playbook with this run's vars", code == 0,
                           f"exit {code}"))
            checks += pack_checks(incident, harness, rendered, [bearer], playbook, name, matrix,
                                  derived=values.get("inventory", ""))
            if not hb.print_checks(checks):
                print("preflight failed — not running", file=sys.stderr)
                return 1
            prepared = prepare()
            judged = name == "judged"
            enabled = {f for f in playbook_flags(judged) if values.get(f) == "on"}
            meta = {
                "mode": "hive-rs",
                "codeguard": codeguard_info(),
                "harness": harness,
                "playbook": {
                    "name": name,
                    "path": str(playbook.relative_to(HERE)) if playbook.is_relative_to(HERE)
                    else str(playbook),
                    **playbook_pins(playbook),
                    "vars_redacted_sha256": sha256(redacted.encode()),
                    "flags": sorted(enabled),
                },
                "incident": incident["id"],
                "target": str(target),
                "model": "opus",
                "facet_model": None if name == "solo" else "sonnet",
                "skeptic": "claude" if "skeptic" in enabled else None,
                "coverage": "coverage" in enabled,
                "cards": True,
                "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
                "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
                "checklist_sha256": hb.checklist_sha256(),
                "facets_sha256": sha256(hb.FACETS.read_bytes()),
                **prepared,
                "dispatched_at": dt.datetime.now(dt.UTC).isoformat(),
            }
            (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
            print(run_dir, flush=True)
            proc = subprocess.Popen([harness["bin"], *command(var_file)], env=scrubbed_env())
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
    problem = adopt_replay(run_dir) if replayed else None
    if problem:
        meta.update(exit_code=exit_code, interrupted=interrupted, graded=False, error=problem)
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        print(f"not grading {run_dir}: {problem}", file=sys.stderr)
        return 1
    meta = map_run(run_dir, meta)
    meta["exit_code"] = exit_code
    meta["interrupted"] = interrupted
    if matrix == "only":
        meta.update(graded=False, not_graded="matrix_only")
        (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
        write_funnel(run_dir, incident)
        return 0 if meta["stop_reason"] == "completed" else 1
    meta["graded"] = meta["stop_reason"] == "completed" or args.grade_partial
    (run_dir / "run.json").write_text(json.dumps(meta, indent=2))
    if not meta["graded"]:
        why = f"stop_reason {meta['stop_reason']}" + (f" after {interrupted}" if interrupted else "")
        print(f"not grading {run_dir}: {why}; pass --grade-partial to grade it anyway",
              file=sys.stderr)
        return 130 if interrupted else 1
    args.run_dir = run_dir
    return hb.cmd_collect(args)


def write_funnel(run_dir: Path, incident: dict) -> None:
    """FUNNEL.md and funnel.json from the room alone (no report)."""
    built, stages = funnel.build(run_dir, incident, None)
    (run_dir / "FUNNEL.md").write_text(funnel.render(incident["name"], run_dir, built, stages))
    (run_dir / "funnel.json").write_text(json.dumps(funnel.to_json(built, stages), indent=2))


def new_run_dir(incident: dict, suffix: str) -> Path:
    stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = hb.RUNS / incident["id"] / f"{stamp}-hivers{suffix}"
    run_dir.parent.mkdir(parents=True, exist_ok=True)
    run_dir.mkdir(mode=0o700)
    run_dir.chmod(0o700)
    return run_dir


def main_run(args) -> int:
    name = "judged" if args.judged else "solo" if args.solo else "base"
    playbook = PLAYBOOKS[name]
    incident = tomllib.loads(args.incident.read_text())
    enabled = {f for f in FLAGS + JUDGED_FLAGS if getattr(args, f)}
    matrix = "only" if args.matrix_only else "full" if args.matrix else None
    if args.dry_run:
        return dry_run(incident, enabled, name, args.effort, matrix)
    export(args.incident)
    target = hb.export_dest(incident)
    suffix = "" if name == "base" else f"-{name}"
    run_dir = new_run_dir(incident, suffix + ({"full": "-matrix", "only": "-matrices"}
                                              .get(matrix, "")))
    shutil.copy(args.incident, run_dir / "incident.toml")
    inv = inventory(incident, target) if matrix else ("", 0)
    if matrix:
        (run_dir / INVENTORY_FILE).write_text(inv[0] + "\n")
    if args.effort:
        playbook = effort_playbook(playbook, args.effort, run_dir / "pack")
    os.environ["AUDIT_MCP_BEARER"] = secrets.token_urlsafe(32)
    return launch(
        args, incident=incident, target=target, run_dir=run_dir, playbook=playbook, name=name,
        prepare=lambda: {
            **({"reviewer_effort": args.effort} if args.effort else {}),
            **({"matrix_mode": matrix, "inventory_rows": inv[1],
                "inventory_chars": len(inv[0])} if matrix else {}),
        },
        values_for=lambda url, bearer: arm_vars(name, incident, url, bearer, enabled, matrix, inv),
        command=lambda var_file: [
            "run", str(playbook), "--workspace", str(target), "--run-dir", str(run_dir / "hive"),
            "--var-file", str(var_file), "--brief", brief_text(incident, name, matrix)],
    )


# --------------------------------------------------------------------------
# Replay
# --------------------------------------------------------------------------


def replay_playbook(choice: str | None, parent_meta: dict) -> tuple[Path, str]:
    """(playbook path, name): a PLAYBOOKS name, a path, or the parent's playbook."""
    parent = parent_meta.get("playbook") or {}
    if choice in PLAYBOOKS:
        return PLAYBOOKS[choice], choice
    path = Path(choice) if choice else HERE / parent["path"]
    path = path.resolve()
    named = next((n for n, p in PLAYBOOKS.items() if p.resolve() == path), None)
    return path, named or parent["name"]


def replay_command(parent: Path, phase: str, playbook: Path, var_file: Path,
                   out: Path) -> list[str]:
    return ["replay", str(parent / "hive"), "--from", phase, "--playbook", str(playbook),
            "--var-file", str(var_file), "--out", str(out)]


def adopt_replay(run_dir: Path) -> str | None:
    """Move the run `hive replay` wrote under <run_dir>/replay-out to <run_dir>/hive;
    why it could not, otherwise."""
    out = run_dir / REPLAY_OUT
    made = sorted(p for p in out.iterdir() if p.is_dir()) if out.is_dir() else []
    if len(made) != 1:
        return f"hive replay left {len(made)} run dirs in {out}, expected 1"
    made[0].rename(run_dir / "hive")
    out.rmdir()
    return None


def proof_phase(playbook: Path) -> str | None:
    """Id of the first phase whose prompts ask for proof files."""
    pb = tomllib.loads(playbook.read_text())
    asks = {k for k, v in (pb.get("prompts") or {}).items()
            if isinstance(v, str) and PROOFS.as_posix() in v}
    for phase in pb.get("phases") or []:
        used = {phase.get(k) for k in ("prompt", "host_prompt", "turn_prompt", "pending_prompt",
                                       "judge_prompt")}
        used |= set(phase.get("followups") or [])
        used |= set((phase.get("role_extra") or {}).values())
        used |= set((phase.get("role_prompts") or {}).values())
        if used & asks:
            return phase["id"]
    return None


def phase_ids(playbook: Path) -> list[str]:
    ids = [p["id"] for p in tomllib.loads(playbook.read_text()).get("phases") or []]
    return list(dict.fromkeys(ids))


def restore_proofs(parent: Path, target: Path, playbook: Path, phase: str) -> dict:
    """Copy the parent's proofs into the export when the checkpoint before `phase`
    comes after the first proof-writing phase; say why not otherwise."""
    src = parent / "proofs"
    writer = proof_phase(playbook)
    ids = phase_ids(playbook)
    if writer is None or phase not in ids or ids.index(phase) <= ids.index(writer):
        why = f"--from {phase} is not after {writer or 'any proof-writing phase'}"
    elif not src.is_dir():
        why = f"{src} does not exist"
    else:
        shutil.copytree(src, target / PROOFS, dirs_exist_ok=True)
        return {"restored": sum(1 for p in src.rglob("*") if p.is_file())}
    print(f"not restoring the parent's proofs: {why}", file=sys.stderr)
    return {"restored": 0, "skipped": why}


def seed_cost(parent: Path, playbook: Path, phase: str) -> float:
    """Seat cost the parent's checkpoint before `phase` carries into a replay."""
    ids = phase_ids(playbook)
    done = ids.index(phase) if phase in ids else None
    for path in sorted((parent / "hive" / "state").glob("*.json")):
        cp = json.loads(path.read_text())
        if cp.get("done") == done:
            return round(sum(s.get("cost_usd") or 0 for s in (cp.get("seats") or {}).values()), 4)
    return 0.0


def playbook_changed(parent_sha: str | None, playbook: Path) -> bool | None:
    """Whether `playbook` differs from the one the parent ran, warning when it does;
    None when the parent recorded no sha."""
    if not parent_sha:
        return None
    sha = sha256(playbook.read_bytes())
    if sha == parent_sha:
        return False
    print(f"warning: replaying with playbook {playbook.name} sha256 {sha[:12]}, but the "
          f"parent ran sha256 {parent_sha[:12]}: phases before --from came from the "
          "parent's playbook", file=sys.stderr)
    return True


def current_incident(incident_id: str) -> Path:
    path = HERE / "incidents" / f"{incident_id}.toml"
    if not path.is_file():
        raise SystemExit(f"no incidents/{incident_id}.toml to replay against")
    return path


def main_replay(args) -> int:
    parent = args.run_dir.resolve()
    parent_meta = json.loads((parent / "run.json").read_text())
    incident_path = current_incident(parent_meta["incident"])
    incident = tomllib.loads(incident_path.read_text())
    if incident.get("held_out"):
        print(f"refusing: {incident['id']} is held out and is never replayed", file=sys.stderr)
        return 1
    playbook, name = replay_playbook(args.playbook, parent_meta)
    parent_sha = (parent_meta.get("playbook") or {}).get("sha256")
    changed = playbook_changed(parent_sha, playbook)
    values = json.loads((parent / "vars.redacted.json").read_text())
    args.port = urlparse(values["bridge_url"]).port
    if args.dry_run:
        out = Path("<new run dir>") / REPLAY_OUT
        print(shlex.join([str(hive_bin()), *replay_command(parent, args.from_phase, playbook,
                                                           Path("<var file>"), out)]))
        return 0
    bearer_file = parent / BEARER_FILE
    if not bearer_file.is_file():
        print(f"{parent} kept no {BEARER_FILE}: hive replay needs the parent's exact vars, "
              "bridge bearer included", file=sys.stderr)
        return 1
    target = hb.export_dest(incident)
    if Path(parent_meta["target"]) != target:
        print(f"parent ran in {parent_meta['target']}, the incident now exports to {target}",
              file=sys.stderr)
        return 1
    export(incident_path)
    run_dir = new_run_dir(incident, f"-replay-{args.from_phase}")
    shutil.copy(incident_path, run_dir / "incident.toml")
    os.environ["AUDIT_MCP_BEARER"] = bearer_file.read_text()
    return launch(
        args, incident=incident, target=target, run_dir=run_dir, playbook=playbook, name=name,
        values_for=lambda url, bearer: {**values, "bridge_url": url, "bridge_bearer": bearer},
        command=lambda var_file: replay_command(parent, args.from_phase, playbook, var_file,
                                                run_dir / REPLAY_OUT),
        prepare=lambda: {"parent": str(parent), "from": args.from_phase,
                         "parent_playbook_sha256": parent_sha, "playbook_changed": changed,
                         "seed_cost_usd": seed_cost(parent, playbook, args.from_phase),
                         "proofs": restore_proofs(parent, target, playbook, args.from_phase)},
        replayed=True,
    )


def replay_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="hive_rs.py replay",
                                description="replay a hive-rs run from one phase on")
    p.add_argument("run_dir", type=Path, help="the parent run directory")
    p.add_argument("--from", dest="from_phase", required=True, help="first phase to play again")
    p.add_argument("--playbook",
                   help=f"{' or '.join(PLAYBOOKS)}, or a path; default: the parent's playbook")
    p.add_argument("--grade-partial", action="store_true",
                   help="grade a run that did not complete (interrupted or error)")
    p.add_argument("--dry-run", action="store_true", help="print the hive command only")
    return p


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["replay"]:
        return main_replay(replay_parser().parse_args(argv[1:]))
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("incident", type=Path)
    p.add_argument("--port", type=int, default=DEFAULT_PORT)
    p.add_argument("--skeptic", action="store_true", help="add the skeptic seat (opus)")
    p.add_argument("--coverage", action="store_true", help="second blind pass over unreached cells")
    p.add_argument("--grade-partial", action="store_true",
                   help="grade a run that did not complete (interrupted or error)")
    p.add_argument("--dry-run", action="store_true", help="validate and dry-run the playbook only")
    p.add_argument("--judged", action="store_true",
                   help="run hive_pack/audit-judged.toml (evidence-checked judging rules)")
    p.add_argument("--falsify", action="store_true",
                   help="judged: other seats try to break the CHECKED-SOUND claims in the ledger")
    p.add_argument("--appeal", action="store_true",
                   help="judged: authors appeal lowered or rejected claims to the judge seat")
    p.add_argument("--judge", action="store_true",
                   help="judged: the judge seat rules on every disputed claim before the report")
    p.add_argument("--solo", action="store_true",
                   help="run hive_pack/audit-solo.toml (one opus seat holding every role)")
    p.add_argument("--matrix", action="store_true",
                   help="solo: three matrix workers (guard, exit, actor) before the auditor, "
                        "with a gap ledger the report must account for")
    p.add_argument("--matrix-only", action="store_true",
                   help="solo: run the three matrix workers alone; not graded, funnel only")
    p.add_argument("--effort", choices=EFFORTS,
                   help="judged: reasoning effort for the reviewer seats (default: the model's)")
    p.add_argument("--facets", type=Path, help="facet briefs file (default facets.toml)")
    p.add_argument("--checklist", type=Path,
                   help="checklist the bridge serves (default backend/mcp_bridge/audit_checklist.md)")
    args = p.parse_args(argv)
    if args.facets:
        hb.FACETS = args.facets.resolve()
    if args.checklist:
        hb.CHECKLIST = args.checklist.resolve()
    os.environ["AUDIT_CHECKLIST"] = str(hb.CHECKLIST)
    misused = [f"--{f}" for f in (*JUDGED_FLAGS, "effort") if getattr(args, f)]
    if misused and not args.judged:
        p.error(f"{', '.join(misused)} need --judged (the judged playbook)")
    clashes = [f"--{f}" for f in ("judged", *FLAGS) if getattr(args, f)]
    if args.solo and clashes:
        p.error(f"--solo runs one seat and takes no {', '.join(clashes)}")
    if (args.matrix or args.matrix_only) and not args.solo:
        p.error("--matrix and --matrix-only need --solo")
    if args.matrix and args.matrix_only:
        p.error("give --matrix or --matrix-only, not both")
    return main_run(args)


if __name__ == "__main__":
    sys.exit(main())
