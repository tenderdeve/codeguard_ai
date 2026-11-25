#!/usr/bin/env python3
"""Where each answer-key vector surfaced, and where it was lost, in one run.

    python3 funnel.py <run-dir> [--incident incident.toml] [--report report.html]
        [--out-dir DIR]
    python3 funnel.py --aggregate <run-dir> [<run-dir> ...] [--out-dir DIR]

Stages: blind notes -> cross-review/discussion (room) -> ledger -> report.
Reads room.jsonl (python hive and Rust hive-room share the event schema:
seq, seat, kind, body, to, re), ledger.json and hive.md from the run dir or its
hive/ subdir; a run with none of them (headless, desk) has a report stage only.
A mention is a finding-sized chunk of agent text that names the vector's file
and mechanism near one of its functions, the same test the report grader
applies, with the function named in the same chunk (or in the lettered
sub-item the mechanism sits in). A vector is DETECTED when a report finding (any
severity) or a ledger finding names it. A vector nobody noticed is NEAR when a
FOUND or LEADS chunk names one of its functions and at least two of its bug-class
stems (words of its mechanism phrases that are rare in the run's findings) but not
the mechanism itself. Writes FUNNEL.md and funnel.json to --out-dir (default: the run
dir). --aggregate prints, per bug, hit, detected and near k/n and where it was
lost, and per run the findings, unmatched >=Medium findings, evidence ok,
falsify broken and cost; with --out-dir it also writes AGGREGATE.md and
aggregate.json.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from dataclasses import asdict, dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import grade  # noqa: E402

STAGES = ("blind", "room", "ledger", "report")
CHUNK_START = re.compile(
    r"^\s*(?:#{1,6}\s|\d{1,2}[.)]\s+\*\*|\*\*\s*\d{1,2}[.)]|\*\*[A-Z]|[-*]\s+\*\*|[-*]\s+[^|\n]{1,80}\|)"
)
HEADING = re.compile(r"^\s*#{1,6}\s+(.*)$")
REVIEWER = re.compile(r"^\s*#{1,6}\s*Reviewer:\s*(.+?)\s*$", re.I)
SKIP_SECTIONS = ("FUNCTIONS",)
CAP_SEVERITY = re.compile(r"\b(?=(?:Critical|High|Medium|Low|Informational)\b)")
BLIND_DONE = re.compile(r"^Blind round complete", re.I)
SUB_ITEM = re.compile(r"(?:(?<=\s)|^)(?:\([a-z]\)|[a-z][.)])\s")
FINDING_SECTIONS = ("FOUND", "LEAD")
TERM = re.compile(r"[A-Za-z][A-Za-z0-9_]*")
NEAR_MIN_TERMS = 2
STEM = 5
NEAR_STOP = frozenset({
    "about", "above", "after", "again", "against", "also", "another", "back", "because",
    "been", "before", "being", "below", "between", "both", "cannot", "contract", "could",
    "does", "doesn", "down", "during", "each", "either", "every", "from", "function",
    "functions", "further", "gets", "have", "into", "more", "most", "must", "never", "once",
    "only", "other", "over", "same", "should", "since", "some", "such", "than", "that",
    "their", "them", "then", "there", "these", "they", "this", "those", "through", "under",
    "until", "upon", "user", "users", "very", "were", "what", "when", "where", "which",
    "while", "will", "with", "within", "without", "would",
})


@dataclass
class Mention:
    stage: str
    source: str
    seat: str | None
    kind: str
    severity: str | None
    section: str | None
    excerpt: str
    proof: str | None = None
    supported_by: list[str] = field(default_factory=list)
    objected_by: list[str] = field(default_factory=list)


@dataclass
class VectorFunnel:
    id: str
    title: str
    status: str
    min_severity: str
    first_stage: str | None
    raised_by: str | None
    lost_at: str | None
    stages: dict[str, list[Mention]]
    report: dict
    detected: bool = False
    near: list[Mention] = field(default_factory=list)


def _find(run_dir: Path, name: str) -> Path | None:
    for p in (run_dir / name, run_dir / "hive" / name):
        if p.is_file():
            return p
    return None


def _text(value) -> str:
    return value if isinstance(value, str) else ""


def _names(value) -> list[str]:
    return [str(v) for v in value] if isinstance(value, list) else []


def load_room(run_dir: Path) -> list[dict]:
    """Room events, skipping lines that are not JSON objects."""
    path = _find(run_dir, "room.jsonl")
    if path is None:
        return []
    rows = []
    for n, line in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines(), 1):
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if not isinstance(row, dict):
            continue
        seq = row.get("seq")
        rows.append(
            {
                "seq": seq if isinstance(seq, int) else n,
                "seat": _text(row.get("seat")) or None,
                "kind": _text(row.get("kind")) or "post",
                "body": _text(row.get("body")),
            }
        )
    return rows


def load_ledger(run_dir: Path) -> list[dict] | None:
    """Ledger entries, or None without a ledger; a malformed one reads as empty."""
    path = _find(run_dir, "ledger.json")
    if path is None:
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except ValueError:
        return []
    if isinstance(data, dict):
        data = data.get("findings", [])
    return [e for e in data if isinstance(e, dict)] if isinstance(data, list) else []


def chunks(body: str) -> list[tuple[str | None, str]]:
    """Split agent text into (section, finding-sized chunk) pairs."""
    out: list[tuple[str | None, list[str]]] = []
    section = None
    for line in body.splitlines():
        heading = HEADING.match(line)
        if heading:
            section = heading.group(1).strip()
        if CHUNK_START.match(line) or not out:
            out.append((section, [line]))
        else:
            out[-1][1].append(line)
    return [
        (sec, " ".join(" ".join(lines).split()))
        for sec, lines in out
        if not (sec and sec.upper().startswith(SKIP_SECTIONS))
    ]


def matches(vector: dict, text: str, need_file: bool = True) -> bool:
    return grade.near_match(vector, text, need_file) is not None


def function_pattern(vector: dict) -> re.Pattern | None:
    names = "|".join(re.escape(f) for f in vector.get("functions", []))
    if not names:
        return None
    return re.compile(rf"(?<![A-Za-z0-9_])(?:{names})(?![A-Za-z0-9_])", re.IGNORECASE)


def item_bounds(text: str, at: int) -> tuple[int, int]:
    """The lettered sub-item (``(a)``, ``b)``) around ``at``, else the whole chunk."""
    starts = [m.start() for m in SUB_ITEM.finditer(text)]
    start = max((s for s in starts if s <= at), default=0)
    return start, min((s for s in starts if s > at), default=len(text))


def named_in_item(vector: dict, text: str) -> bool:
    """A mechanism phrase whose chunk, or lettered sub-item when it sits in one,
    names one of the vector's functions; any chunk when the vector lists none."""
    fn = function_pattern(vector)
    if fn is None:
        return True
    return any(
        fn.search(text[slice(*item_bounds(text, at))])
        for at in grade.mechanism_offsets(vector, text)
    )


def noticed(vector: dict, text: str) -> bool:
    return matches(vector, text) and named_in_item(vector, text)


def chunk_severity(text: str) -> str | None:
    return (
        grade.severity_after(grade.SEVERITY_LINE, text, 0, len(text))
        or grade.severity_after(grade.PAREN_SEVERITY, text, 0, len(text))
        or grade.severity_after(CAP_SEVERITY, text, 0, len(text))
    )


def _excerpt(vector: dict, text: str) -> str:
    at = next(iter(grade.mechanism_offsets(vector, text)), 0)
    return text[: min(len(text), 120)] + (
        f" … {text[max(0, at - 80) : at + 120]}" if at > 120 else ""
    )


def blind_end(room: list[dict]) -> int | None:
    """Seq of the "Blind round complete" event: posts before it are blind notes."""
    return next(
        (r["seq"] for r in room if r["kind"] == "system" and BLIND_DONE.match(r["body"])), None
    )


def room_stage_mentions(vector: dict, room: list[dict]) -> list[Mention]:
    blind_end_seq = blind_end(room)
    out = []
    for r in room:
        if r["kind"] in ("system", "brief"):
            continue
        stage = "blind" if blind_end_seq is not None and r["seq"] < blind_end_seq else "room"
        for section, text in chunks(r["body"]):
            if not noticed(vector, text):
                continue
            out.append(
                Mention(
                    stage=stage,
                    source=f"room#{r['seq']}",
                    seat=r["seat"],
                    kind=r["kind"],
                    severity=chunk_severity(text),
                    section=section,
                    excerpt=_excerpt(vector, text),
                )
            )
            break
    return out


def notes_mentions(vector: dict, notes: str) -> list[Mention]:
    out = []
    seat = None
    for part in re.split(r"(?m)^(?=\s*#{1,6}\s*Reviewer:)", notes):
        head = REVIEWER.match(part.splitlines()[0]) if part.strip() else None
        seat = head.group(1) if head else seat
        for section, text in chunks(part):
            if noticed(vector, text):
                out.append(
                    Mention(
                        "blind",
                        "hive.md",
                        seat,
                        "notes",
                        chunk_severity(text),
                        section,
                        _excerpt(vector, text),
                    )
                )
                break
    return out


def stems(text: str) -> set[str]:
    """Content words of four letters or more, cut to their first five: ``refill``
    and ``refills`` are one."""
    words = {w.lower() for w in TERM.findall(text)}
    return {w[:STEM] for w in words if len(w) >= 4 and w not in NEAR_STOP}


def post_chunks(room: list[dict], notes: str) -> list[tuple[str, str | None, str | None, str]]:
    """(source, seat, section, text) of every chunk of the seats' posts, or of the
    reviewers' notes when there is no room."""
    posts = [(f"room#{r['seq']}", r["seat"], r["body"]) for r in room if r["kind"] == "post"]
    if not room:
        posts = [
            ("hive.md", head.group(1) if head else None, part)
            for part in re.split(r"(?m)^(?=\s*#{1,6}\s*Reviewer:)", notes)
            if part.strip()
            for head in [REVIEWER.match(part.splitlines()[0])]
        ]
    return [
        (source, seat, section, text)
        for source, seat, body in posts
        for section, text in chunks(body)
    ]


def class_stems(vector: dict, docs: list[set[str]]) -> set[str]:
    """Stems of the vector's mechanism phrases that at most a quarter of the run's
    FOUND and LEADS chunks use: its bug class without the codebase's common
    vocabulary or its own file and function names."""
    phrases = [*vector["mechanism_any"], *vector.get("mechanism_unordered", [])]
    named = stems(" ".join([vector["file"], *vector.get("functions", [])]))
    common = max(1, len(docs) // 4)
    return {
        s for s in set().union(*map(stems, phrases))
        if s not in named and sum(s in d for d in docs) <= common
    }


def near_mentions(
    vector: dict, posted: list[tuple[str, str | None, str | None, str]]
) -> list[Mention]:
    """FOUND or LEADS chunks that name one of the vector's functions and at least
    two of its bug-class stems, but not its mechanism: one per source."""
    fn = function_pattern(vector)
    if fn is None:
        return []
    found = [c for c in posted if (c[2] or "").upper().startswith(FINDING_SECTIONS)]
    docs = [stems(text) for *_, text in found]
    terms = class_stems(vector, docs)
    out: list[Mention] = []
    for (source, seat, section, text), doc in zip(found, docs, strict=True):
        if any(m.source == source for m in out) or len(terms & doc) < NEAR_MIN_TERMS:
            continue
        if fn.search(text) and not grade.mechanism_offsets(vector, text):
            out.append(
                Mention("near", source, seat, "near", chunk_severity(text), section, text[:200])
            )
    return out


def ledger_sound(entry: dict) -> bool:
    """A judged-ledger entry kept as CHECKED-SOUND that nobody broke."""
    return _text(entry.get("status")).lower() == "sound" and "broken" not in _names(
        entry.get("marks")
    )


def ledger_mentions(vector: dict, ledger: list[dict]) -> list[Mention]:
    out = []
    for entry in ledger:
        title = _text(entry.get("title"))
        text = " ".join(filter(None, (title, _text(entry.get("claim")))))
        if not matches(vector, text, need_file=False):
            continue
        sev = _text(entry.get("severity"))
        out.append(
            Mention(
                stage="ledger",
                source=f"ledger:{entry.get('id')}",
                seat=_text(entry.get("author")) or None,
                kind="ledger",
                severity=grade.severity_at(sev, 0) if sev else None,
                section="CHECKED-SOUND" if ledger_sound(entry) else None,
                excerpt=text[:200],
                proof=_text(entry.get("proof")) or None,
                supported_by=_names(entry.get("supported_by")),
                objected_by=_names(entry.get("objected_by")),
            )
        )
    return out


def find_report(run_dir: Path) -> Path | None:
    score = run_dir / "score.json"
    if score.is_file():
        named = Path(json.loads(score.read_text()).get("report", ""))
        local = run_dir / named.name
        if named.name and local.is_file() and local.suffix.lower() != ".pdf":
            return local
    for pattern in ("*.html", "final-message.md", "report.md", "hive/report.md"):
        found = sorted(run_dir.glob(pattern))
        if found:
            return found[0]
    return None


def available_stages(run_dir: Path, room: list[dict], ledger, report: Path | None) -> list[str]:
    stages = []
    if blind_end(room) is not None or (not room and _find(run_dir, "hive.md")):
        stages.append("blind")
    if room:
        stages.append("room")
    if ledger is not None:
        stages.append("ledger")
    if report is not None:
        stages.append("report")
    return stages


def collect_mentions(run_dir: Path, vectors: list[dict]) -> dict[str, dict[str, list[Mention]]]:
    room = load_room(run_dir)
    ledger = load_ledger(run_dir)
    notes = _find(run_dir, "hive.md")
    out = {}
    for v in vectors:
        stages: dict[str, list[Mention]] = {s: [] for s in STAGES[:3]}
        if room:
            for m in room_stage_mentions(v, room):
                stages[m.stage].append(m)
        elif notes:
            stages["blind"] = notes_mentions(v, notes.read_text(encoding="utf-8", errors="replace"))
        if ledger:
            stages["ledger"] = ledger_mentions(v, ledger)
        out[v["id"]] = stages
    return out


def _judged_sound(m: Mention) -> bool:
    return bool(m.section and "SOUND" in m.section.upper())


def status(
    verdict: str, mentions: dict[str, list[Mention]], dropped: bool = False, near: bool = False
) -> str:
    """The verdict; for a MISS, JUDGED_SOUND when the agents only ever cleared
    the vector (CHECKED-SOUND), NOTICED_DROPPED when they or the report
    discussed it otherwise, NEAR when a finding only came close, MISS when
    nobody did."""
    if verdict != "MISS":
        return verdict
    seen = [m for ms in mentions.values() for m in ms]
    if seen and not dropped and all(_judged_sound(m) for m in seen):
        return "JUDGED_SOUND"
    if dropped or seen:
        return "NOTICED_DROPPED"
    return "NEAR" if near else "MISS"


def detected(reported: bool, mentions: dict[str, list[Mention]]) -> bool:
    """Reported as a finding at any severity, or kept in the ledger as one."""
    return reported or any(not _judged_sound(m) for m in mentions.get("ledger", []))


def build(
    run_dir: Path, incident: dict, report: Path | None
) -> tuple[list[VectorFunnel], list[str]]:
    vectors = incident["vectors"]
    text = grade.report_text(report) if report else ""
    blocks = grade.split_blocks(text)
    results = {r.id: r for r in grade.grade_all(vectors, blocks)}
    mentions = collect_mentions(run_dir, vectors)
    room = load_room(run_dir)
    stages_here = available_stages(run_dir, room, load_ledger(run_dir), report)
    notes = _find(run_dir, "hive.md")
    posted = post_chunks(room, notes.read_text(encoding="utf-8", errors="replace") if notes else "")
    out = []
    for v in vectors:
        r = results[v["id"]]
        per = mentions[v["id"]]
        dropped = grade.unreported_mentions(v, text, blocks) if r.verdict == "MISS" else []
        found = detected(r.detected, per)
        missed = status(r.verdict, per, bool(dropped)) == "MISS"
        near = near_mentions(v, posted) if missed and not found else []
        present = [s for s in STAGES[:3] if per[s]] + (["report"] if r.verdict != "MISS" else [])
        first = present[0] if present else None
        raised = next((m.seat for s in STAGES[:3] for m in per[s]), None)
        if r.verdict == "HIT":
            lost = None
        elif r.verdict == "BELOW_SEVERITY":
            where = "lead only, not a finding" if r.finding_label == "lead" else "report"
            lost = f"severity: {where} {r.reported_severity} < {v['min_severity']}"
        elif dropped:
            lost = "report (discussed outside any finding)"
        elif r.detected:
            lost = "report (a finding the grader cannot credit: no file, or another vector's)"
        elif not present:
            lost = "near (function and class named, mechanism not)" if near else "never surfaced"
        elif all(_judged_sound(m) for s in STAGES[:3] for m in per[s]):
            lost = f"{present[0]} (judged sound)"
        else:
            later = [s for s in stages_here if STAGES.index(s) > STAGES.index(present[-1])]
            lost = later[0] if later else f"after {present[-1]}"
        out.append(
            VectorFunnel(
                id=v["id"],
                title=v["title"],
                status=status(r.verdict, per, bool(dropped), bool(near)),
                min_severity=v["min_severity"],
                first_stage=first,
                raised_by=raised,
                lost_at=lost,
                stages=per,
                report={
                    "verdict": r.verdict,
                    "severity": r.reported_severity,
                    "finding": r.finding_label,
                    "proof": r.proof_status if r.verdict != "MISS" else None,
                    "excerpt": r.excerpt,
                    "dropped": dropped,
                },
                detected=found,
                near=near,
            )
        )
    return out, stages_here


def _stage_cell(ms: list[Mention], available: bool) -> str:
    if not available:
        return "n/a"
    if not ms:
        return "-"
    parts = []
    for m in ms:
        sev = m.severity or "?"
        if m.stage == "ledger":
            extra = f" proof {m.proof}" if m.proof else ""
            if m.objected_by:
                extra += f", objected {'/'.join(m.objected_by)}"
            if _judged_sound(m):
                extra += ", sound"
            parts.append(f"{m.source.split(':', 1)[1]} {sev}{extra}")
        else:
            tag = {"object": "obj", "support": "sup", "answer": "ans"}.get(m.kind, "")
            sec = " CHECKED-SOUND" if _judged_sound(m) else ""
            parts.append(f"{m.seat}{'·' + tag if tag else ''}@{m.source.split('#')[-1]} {sev}{sec}")
    return "; ".join(parts)


def render(name: str, run_dir: Path, funnel: list[VectorFunnel], stages_here: list[str]) -> str:
    n = len(funnel)
    lines = [
        f"# Funnel — {name}",
        f"run: {run_dir}",
        f"stages in this run: {' -> '.join(stages_here) or 'none'}",
        f"hit {sum(f.status == 'HIT' for f in funnel)}/{n}, detected "
        f"{sum(f.detected for f in funnel)}/{n}, near {sum(f.status == 'NEAR' for f in funnel)}/{n}",
        "",
        "| vector | status | blind | room | ledger | report | first seen | lost at |",
        "|---|---|---|---|---|---|---|---|",
    ]
    for f in funnel:
        finding = f.report["finding"]
        label = "(lead only, not a finding)" if finding == "lead" else finding or ""
        rep = (
            f"{f.report['verdict']} {f.report['severity'] or '-'} {label}".strip()
            if "report" in stages_here
            else "n/a"
        )
        cells = [_stage_cell(f.stages[s], s in stages_here) for s in STAGES[:3]]
        first = f"{f.first_stage} ({f.raised_by})" if f.raised_by else (f.first_stage or "-")
        lines.append(
            f"| {f.id} | {f.status} | {' | '.join(cells)} | {rep} | {first} | {f.lost_at or '-'} |"
        )
    lines.append("")
    lines.append(
        "Cells: seat[·sup/obj/ans]@seq severity (severity is the first one stated near the"
    )
    lines.append("mention, best effort). Excerpts for a human to confirm the mechanism:")
    for f in funnel:
        for d in f.report.get("dropped", []):
            lines.append(f"- {f.id} report, outside any finding: {d}")
        for s in STAGES[:3]:
            for m in f.stages[s]:
                lines.append(f"- {f.id} {m.source} ({m.seat}, {m.section or m.kind}): {m.excerpt}")
        for m in f.near:
            lines.append(f"- {f.id} near {m.source} ({m.seat}): {m.excerpt}")
    return "\n".join(lines) + "\n"


def to_json(funnel: list[VectorFunnel], stages_here: list[str]) -> dict:
    return {"stages": stages_here, "vectors": [asdict(f) for f in funnel]}


UNMATCHED_LEVELS = frozenset({"critical", "high", "medium"})


def run_summary(run_dir: Path) -> dict:
    """One run's per-vector outcome and report-level counts, for --aggregate."""
    incident = tomllib.loads((run_dir / "incident.toml").read_text())
    vectors = incident["vectors"]
    report = find_report(run_dir)
    funnel, _ = build(run_dir, incident, report)
    blocks = grade.split_blocks(grade.report_text(report) if report else "")
    results = grade.grade_all(vectors, blocks)
    meta_path = run_dir / "run.json"
    meta = json.loads(meta_path.read_text()) if meta_path.is_file() else {}
    judging = meta.get("judging") or {}
    evidence = judging.get("evidence") or {}
    return {
        "run": str(run_dir),
        "incident": incident["id"],
        "vectors": {
            f.id: {"status": f.status, "lost_at": f.lost_at, "detected": f.detected}
            for f in funnel
        },
        "findings": len({b.label for b in blocks if not b.lead}),
        "unmatched": len(grade.unmatched_serious(blocks, vectors, results, UNMATCHED_LEVELS)),
        "evidence_ok": evidence.get("ok"),
        "evidence_checked": evidence.get("checked"),
        "falsify_broken": (judging.get("falsify") or {}).get("broken"),
        "cost_usd": meta.get("total_cost_usd"),
    }


def _total(runs: list[dict], key: str) -> float | None:
    values = [r[key] for r in runs if r[key] is not None]
    return round(sum(values), 2) if values else None


def aggregate(run_dirs: list[Path]) -> dict:
    runs = [run_summary(d) for d in run_dirs]
    bugs: dict[str, dict] = {}
    for r in runs:
        for vid, v in r["vectors"].items():
            bug = bugs.setdefault(
                f"{r['incident']} {vid}", {"hit": 0, "detected": 0, "near": 0, "n": 0, "lost_at": {}}
            )
            bug["n"] += 1
            bug["hit"] += v["status"] == "HIT"
            bug["detected"] += v["detected"]
            bug["near"] += v["status"] == "NEAR"
            if v["lost_at"]:
                bug["lost_at"][v["lost_at"]] = bug["lost_at"].get(v["lost_at"], 0) + 1
    ok, checked = _total(runs, "evidence_ok"), _total(runs, "evidence_checked")
    return {
        "runs": runs,
        "bugs": bugs,
        "totals": {
            "evidence_ok_pct": round(100 * ok / checked) if checked else None,
            "falsify_broken": _total(runs, "falsify_broken"),
            "unmatched": _total(runs, "unmatched"),
            "findings": _total(runs, "findings"),
            "cost_usd": _total(runs, "cost_usd"),
        },
    }


def _cell(value) -> str:
    return "-" if value is None else str(value)


def render_aggregate(agg: dict) -> str:
    lines = [
        f"# Funnel aggregate — {len(agg['runs'])} runs",
        "",
        (
            "| run | hits | detected | near | findings | unmatched >=Medium | evidence ok "
            "| falsify broken | cost $ |"
        ),
        "|---|---|---|---|---|---|---|---|---|",
    ]
    for r in agg["runs"]:
        vs = r["vectors"].values()
        n = len(vs)
        counts = (
            f"{sum(v['status'] == 'HIT' for v in vs)}/{n} | {sum(v['detected'] for v in vs)}/{n} | "
            f"{sum(v['status'] == 'NEAR' for v in vs)}/{n}"
        )
        evidence = (
            f"{r['evidence_ok']}/{r['evidence_checked']}" if r["evidence_checked"] else "-"
        )
        lines.append(
            f"| {r['run']} | {counts} | {r['findings']} | {r['unmatched']} | "
            f"{evidence} | {_cell(r['falsify_broken'])} | {_cell(r['cost_usd'])} |"
        )
    lines += ["", "| bug | hit k/n | detected k/n | near k/n | lost at |", "|---|---|---|---|---|"]
    for name, bug in agg["bugs"].items():
        lost = "; ".join(f"{where} x{n}" for where, n in sorted(bug["lost_at"].items())) or "-"
        lines.append(
            f"| {name} | {bug['hit']}/{bug['n']} | {bug['detected']}/{bug['n']} | "
            f"{bug['near']}/{bug['n']} | {lost} |"
        )
    t = agg["totals"]
    pct = f"{t['evidence_ok_pct']}%" if t["evidence_ok_pct"] is not None else "n/a"
    lines += [
        "",
        (
            f"evidence ok {pct}; falsify broken {_cell(t['falsify_broken'])}; "
            f"unmatched >=Medium {_cell(t['unmatched'])}; findings {_cell(t['findings'])}; "
            f"cost ${_cell(t['cost_usd'])}"
        ),
    ]
    return "\n".join(lines) + "\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("run_dir", type=Path, nargs="?")
    ap.add_argument("--incident", type=Path)
    ap.add_argument("--report", type=Path)
    ap.add_argument("--out-dir", type=Path)
    ap.add_argument("--aggregate", type=Path, nargs="+", metavar="RUN_DIR")
    args = ap.parse_args()
    if args.aggregate:
        agg = aggregate(args.aggregate)
        text = render_aggregate(agg)
        if args.out_dir:
            args.out_dir.mkdir(parents=True, exist_ok=True)
            (args.out_dir / "AGGREGATE.md").write_text(text)
            (args.out_dir / "aggregate.json").write_text(json.dumps(agg, indent=2))
        print(text)
        return 0
    if args.run_dir is None:
        ap.error("give a run dir or --aggregate RUN_DIR ...")
    incident_path = args.incident or args.run_dir / "incident.toml"
    incident = tomllib.loads(incident_path.read_text())
    report = args.report or find_report(args.run_dir)
    funnel, stages_here = build(args.run_dir, incident, report)
    out = args.out_dir or args.run_dir
    out.mkdir(parents=True, exist_ok=True)
    text = render(incident["name"], args.run_dir, funnel, stages_here)
    (out / "FUNNEL.md").write_text(text)
    (out / "funnel.json").write_text(json.dumps(to_json(funnel, stages_here), indent=2))
    print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
