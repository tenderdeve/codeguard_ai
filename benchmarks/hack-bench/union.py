#!/usr/bin/env python3
"""Union recall over several runs of one incident, regraded offline against its TOML.

    python3 union.py <incident.toml> RUN_DIR... [--prior RUN_DIR...] [--json OUT] [--aggregate]

Per run: vectors detected, hit and noticed (raised at all), unmatched Critical/High
findings, the run's solo strategy (run.json, default sweep) and whether the audit-turn
reply opened with that strategy's marker. Across runs: the union detected and hit,
recall@k (mean union size over every k-subset of runs, k = 1, 3, N), vectors newly
raised (detected by the union and by no --prior run) and the ceiling (union of runs
and priors). Unique unmatched findings count exact normalised titles (an upper bound).
--aggregate prints and writes counts only, no vector ids.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from itertools import combinations
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import funnel
import grade
import hive_rs

TITLE_END = re.compile(r"\n|\s+Severity\b", re.IGNORECASE)
TITLE_ID = re.compile(r"^(?:[CHMLI]-\s?\d{1,2}|F-\s?\d{1,2})\s*[:.)-]?\s*")


def strategy_of(run_dir: Path) -> str:
    meta = run_dir / "run.json"
    playbook = json.loads(meta.read_text()).get("playbook") if meta.is_file() else None
    return (playbook or {}).get("strategy") or "sweep"


def audit_reply(run_dir: Path) -> str:
    """Agent text answering the first prompt in transcript-solo.jsonl."""
    path = run_dir / "transcript-solo.jsonl"
    if not path.is_file():
        return ""
    prompts, parts = 0, []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            frame = json.loads(line)
        except ValueError:
            continue
        if frame.get("dir") == "out" and frame.get("method") == "session/prompt":
            prompts += 1
            if prompts > 1:
                break
            continue
        params = frame.get("params")
        update = params.get("update") if isinstance(params, dict) else None
        if prompts == 1 and isinstance(update, dict) and update.get("sessionUpdate") == "agent_message_chunk":
            parts.append((update.get("content") or {}).get("text") or "")
    return "".join(parts)


def adopted(run_dir: Path, marker: str) -> bool | None:
    return marker in audit_reply(run_dir) if marker else None


def title(unmatched: str) -> str:
    text = TITLE_ID.sub("", unmatched.split(": ", 1)[-1].lstrip("#*_` "))
    text = TITLE_END.split(text, 1)[0]
    return " ".join(re.sub(r"[*_`#]", "", text).lower().split())


def run_outcome(run_dir: Path, incident: dict, markers: dict[str, str]) -> dict:
    report = funnel.find_report(run_dir)
    vectors, _ = funnel.build(run_dir, incident, report)
    blocks = grade.split_blocks(grade.report_text(report) if report else "")
    results = grade.grade_all(incident["vectors"], blocks)
    strategy = strategy_of(run_dir)
    return {
        "run": str(run_dir),
        "strategy": strategy,
        "adopted": adopted(run_dir, markers.get(strategy, "")),
        "detected": [v.id for v in vectors if v.detected],
        "hit": [v.id for v in vectors if v.status == "HIT"],
        "noticed": [v.id for v in vectors if v.status != "MISS"],
        "unmatched_ch": [title(u) for u in grade.unmatched_serious(blocks, incident["vectors"], results)],
    }


def recall_at_k(sets: list[set[str]], k: int) -> float | None:
    if not 0 < k <= len(sets):
        return None
    sizes = [len(set().union(*group)) for group in combinations(sets, k)]
    return round(sum(sizes) / len(sizes), 2)


def union(incident: dict, run_dirs: list[Path], priors: list[Path]) -> dict:
    markers = {name: s.get("marker", "") for name, s in hive_rs.strategies().items()}
    runs = [run_outcome(d, incident, markers) for d in run_dirs]
    prior = [run_outcome(d, incident, markers) for d in priors]
    detected = [set(r["detected"]) for r in runs]
    union_detected = set().union(*detected)
    prior_detected = set().union(*(set(r["detected"]) for r in prior))
    order = [v["id"] for v in incident["vectors"]]

    def ids(found: set[str]) -> list[str]:
        return [i for i in order if i in found]

    titles = [t for r in runs for t in r["unmatched_ch"]]
    ks = sorted({1, 3, len(runs)})
    return {
        "incident": incident["id"],
        "vectors": len(order),
        "runs": runs,
        "union": {
            "detected": ids(union_detected),
            "hit": ids(set().union(*(set(r["hit"]) for r in runs))),
            "noticed": ids(set().union(*(set(r["noticed"]) for r in runs))),
        },
        "recall_at_k": {str(k): recall_at_k(detected, k) for k in ks},
        "prior": {"runs": len(prior), "detected": ids(prior_detected)},
        "newly_raised": ids(union_detected - prior_detected),
        "ceiling": ids(union_detected | prior_detected),
        "unmatched_ch": {
            "per_run": [len(r["unmatched_ch"]) for r in runs],
            "raw": len(titles),
            "unique": len(set(titles)),
            "mean_per_run": round(len(titles) / len(runs), 2) if runs else None,
        },
    }


def counts_only(summary: dict) -> dict:
    def count(value):
        return len(value) if isinstance(value, list) else value

    return {
        **summary,
        "runs": [{k: count(v) if k != "run" else v for k, v in r.items()} for r in summary["runs"]],
        "union": {k: len(v) for k, v in summary["union"].items()},
        "prior": {**summary["prior"], "detected": len(summary["prior"]["detected"])},
        "newly_raised": len(summary["newly_raised"]),
        "ceiling": len(summary["ceiling"]),
    }


def _n(value) -> int:
    return value if isinstance(value, int) else len(value)


def render(s: dict) -> str:
    n = s["vectors"]
    lines = [f"# Union — {s['incident']}, {len(s['runs'])} runs, {n} vectors", "",
             "| run | strategy | adopted | detected | hit | noticed | unmatched C/H |",
             "|---|---|---|---|---|---|---|"]
    for r in s["runs"]:
        cells = [f"{_n(r[k])}/{n}" for k in ("detected", "hit", "noticed")]
        adopted_cell = "-" if r["adopted"] is None else str(r["adopted"]).lower()
        lines.append(f"| {Path(r['run']).name} | {r['strategy']} | {adopted_cell} | "
                     f"{' | '.join(cells)} | {_n(r['unmatched_ch'])} |")
    u = s["union"]
    lines += ["", (f"union detected {_n(u['detected'])}/{n}, hit {_n(u['hit'])}/{n}, "
                   f"noticed {_n(u['noticed'])}/{n}")]
    lines.append("recall@k: " + ", ".join(f"@{k} {v}" for k, v in s["recall_at_k"].items()))
    lines.append(f"prior runs {s['prior']['runs']}: detected {_n(s['prior']['detected'])}/{n}; "
                 f"newly raised {_n(s['newly_raised'])}; ceiling {_n(s['ceiling'])}/{n}")
    ch = s["unmatched_ch"]
    lines.append(f"unmatched C/H: raw {ch['raw']}, unique titles {ch['unique']}, "
                 f"per run {ch['mean_per_run']}")
    if isinstance(u["detected"], list):
        lines.append("")
        lines.append(f"union detected: {', '.join(u['detected']) or '-'}")
        lines.append(f"newly raised: {', '.join(s['newly_raised']) or '-'}")
        lines.append(f"ceiling: {', '.join(s['ceiling']) or '-'}")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("incident", type=Path)
    ap.add_argument("run_dirs", type=Path, nargs="+", metavar="RUN_DIR")
    ap.add_argument("--prior", type=Path, nargs="+", default=[], metavar="RUN_DIR")
    ap.add_argument("--json", type=Path)
    ap.add_argument("--aggregate", action="store_true", help="counts only, no vector ids")
    args = ap.parse_args(argv)
    incident = tomllib.loads(args.incident.read_text())
    if incident.get("held_out"):
        ap.error(f"{incident['id']} is held out: not regraded")
    summary = union(incident, args.run_dirs, args.prior)
    if args.aggregate:
        summary = counts_only(summary)
    if args.json:
        args.json.write_text(json.dumps(summary, indent=2))
    print(render(summary), end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
