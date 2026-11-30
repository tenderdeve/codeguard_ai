"""Build the audit-lessons corpus from pinned Code4rena reports.

    python -m scripts.build_audit_lessons --dry-run
    python -m scripts.build_audit_lessons --stage extract --limit 50 --budget-usd 10
    python -m scripts.build_audit_lessons --stage index

``extract`` calls the local ``claude`` CLI (Claude Code login, not an API key)
and needs the hack-bench incidents for exclusion; ``index`` embeds, dedupes and
upserts and runs where the embedder and Qdrant are reachable (backend-hackbench).
Both resume from the state file in the data dir.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import re
import sys
import tomllib
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

from core.integrations.lessons import exclusion, extract, index
from core.integrations.lessons.c4_reports import Report, parse_report
from core.utils.logger import logger

BACKEND = Path(__file__).resolve().parents[1]
MANIFEST = BACKEND / "data" / "lesson_sources.toml"
DATA_DIR = BACKEND / "data" / "lessons"
INCIDENTS = BACKEND.parent / "benchmarks" / "hack-bench" / "incidents"
FETCH_TIMEOUT_SECS = 60
_PINNED_URL = re.compile(r"^https://raw\.githubusercontent\.com/[\w.-]+/[\w.-]+/[0-9a-f]{40}/[\w./-]+\.md$")


@dataclass
class Plan:
    reports: list[Report] = field(default_factory=list)
    skipped: list[tuple[str, str]] = field(default_factory=list)


def load_manifest(path: Path) -> tuple[str, list[dict]]:
    manifest = tomllib.loads(path.read_text())
    cutoff = manifest["cutoff"]
    entries = manifest.get("reports", [])
    for entry in entries:
        if not _PINNED_URL.match(entry["url"]):
            raise SystemExit(f"{entry['contest']}: url must be a raw GitHub URL pinned to a commit SHA")
    return cutoff, entries


def fetch(url: str, cache: Path) -> str:
    if cache.exists():
        return cache.read_text()
    with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_SECS) as resp:
        text = resp.read().decode("utf-8", errors="replace")
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_text(text)
    return text


def plan_reports(entries: list[dict], cutoff: str, terms: list[str], data_dir: Path) -> Plan:
    plan = Plan()
    for entry in entries:
        contest, date = entry["contest"], entry["report_date"]
        if date >= cutoff:
            plan.skipped.append((contest, f"report_date {date} is not before cutoff {cutoff}"))
            continue
        md = fetch(entry["url"], data_dir / "raw" / f"{contest}.md")
        report = parse_report(md, contest, entry["url"], date)
        blocked = exclusion.report_blocked(report, md, terms)
        if blocked:
            plan.skipped.append((contest, f"names withheld term {', '.join(blocked)}"))
            continue
        if not report.findings:
            plan.skipped.append((contest, "no High/Medium findings"))
            continue
        plan.reports.append(report)
    for contest, reason in plan.skipped:
        logger.info(f"[lessons] skip {contest}: {reason}")
    return plan


def _load_state(path: Path) -> dict:
    return json.loads(path.read_text()) if path.exists() else {"done": {}, "cost_usd": 0.0}


def _save_state(path: Path, state: dict) -> None:
    path.write_text(json.dumps(state, indent=2, sort_keys=True))


def _append_jsonl(path: Path, row: dict) -> None:
    with path.open("a") as fh:
        fh.write(json.dumps(row, sort_keys=True) + "\n")


def _read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def run_extract(plan: Plan, terms: list[str], data_dir: Path, limit: int | None, budget_usd: float) -> dict:
    state_path = data_dir / "state.json"
    state = _load_state(state_path)
    calls = 0
    for report in plan.reports:
        for finding in report.findings:
            sid = extract.source_id(report, finding)
            if sid in state["done"]:
                continue
            if limit is not None and calls >= limit:
                return state
            if state["cost_usd"] >= budget_usd:
                logger.warning(f"[lessons] budget ${budget_usd:.2f} reached at ${state['cost_usd']:.2f}; stopping")
                return state
            calls += 1
            try:
                result = extract.extract_lesson(report, finding)
            except extract.ExtractionError as exc:
                logger.warning(f"[lessons] {sid}: extraction failed: {exc}")
                state["done"][sid] = "error"
                _save_state(state_path, state)
                continue
            state["cost_usd"] = round(state["cost_usd"] + result.cost_usd, 4)
            lesson = result.lesson
            status = "kept"
            if blocked := exclusion.lesson_blocked(lesson, terms):
                status = f"withheld:{','.join(blocked)}"
            elif named := exclusion.names_source(lesson, report):
                status = f"names_source:{','.join(named)}"
            else:
                _append_jsonl(data_dir / "candidates.jsonl", lesson)
            logger.info(f"[lessons] {sid}: {status} (${result.cost_usd:.4f}, total ${state['cost_usd']:.2f})")
            state["done"][sid] = status
            _save_state(state_path, state)
    return state


async def run_index(data_dir: Path) -> tuple[int, int]:
    candidates = _read_jsonl(data_dir / "candidates.jsonl")
    if not candidates:
        return 0, 0
    vectors = await index.embed_lessons(candidates)
    kept: list[dict] = []
    kept_vectors: list[tuple[str, list[float]]] = []
    for lesson, vector in zip(candidates, vectors, strict=True):
        if dup := index.duplicate_of(vector, kept_vectors):
            logger.info(f"[lessons] {lesson['source_id']}: duplicate of {dup}")
            continue
        kept.append(lesson)
        kept_vectors.append((lesson["source_id"], vector))
    out = data_dir / "lessons.jsonl"
    out.write_text("".join(json.dumps(lesson, sort_keys=True) + "\n" for lesson in kept))
    await index.upsert_lessons(kept, [v for _sid, v in kept_vectors])
    logger.info(f"[lessons] indexed {len(kept)} of {len(candidates)} into {index.LESSONS_COLLECTION}")
    return len(kept), len(candidates) - len(kept)


def _print_plan(plan: Plan, limit: int | None, budget_usd: float) -> None:
    findings = [f for r in plan.reports for f in r.findings]
    todo = findings[:limit] if limit is not None else findings
    print(f"reports kept {len(plan.reports)}, skipped {len(plan.skipped)}")
    for contest, reason in plan.skipped:
        print(f"  skip {contest}: {reason}")
    for report in plan.reports:
        high = sum(f.severity == "high" for f in report.findings)
        print(f"  keep {report.contest} ({report.report_date}): {high}H {len(report.findings) - high}M")
    estimate = extract.estimate_cost_usd(todo)
    print(
        f"findings {len(findings)}, to extract {len(todo)}; est. {extract.MODEL} cost "
        f"${estimate:.2f} (cap ${budget_usd:.2f})"
    )


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--stage", choices=("extract", "index", "all"), default="all")
    p.add_argument("--dry-run", action="store_true", help="fetch, split and filter only; no LLM, no embedding")
    p.add_argument("--limit", type=int, help="max extraction calls this run")
    p.add_argument("--budget-usd", type=float, default=10.0, help="stop once CLI-reported cost reaches this")
    p.add_argument("--manifest", type=Path, default=MANIFEST)
    p.add_argument("--data-dir", type=Path, default=DATA_DIR)
    p.add_argument("--incidents", type=Path, default=INCIDENTS)
    args = p.parse_args(argv)
    args.data_dir.mkdir(parents=True, exist_ok=True)

    if args.stage in ("extract", "all") or args.dry_run:
        incidents = exclusion.load_incidents(args.incidents)
        if not incidents:
            print(f"no incident tomls under {args.incidents}; refusing to build without exclusion", file=sys.stderr)
            return 1
        terms = exclusion.ingest_terms(incidents)
        cutoff, entries = load_manifest(args.manifest)
        plan = plan_reports(entries, cutoff, terms, args.data_dir)
        if args.dry_run:
            _print_plan(plan, args.limit, args.budget_usd)
            return 0
        state = run_extract(plan, terms, args.data_dir, args.limit, args.budget_usd)
        kept = sum(v == "kept" for v in state["done"].values())
        print(f"extracted {len(state['done'])} findings, kept {kept}, cost ${state['cost_usd']:.2f}")
    if args.stage in ("index", "all"):
        indexed, dupes = asyncio.run(run_index(args.data_dir))
        print(f"indexed {indexed}, duplicates dropped {dupes}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
