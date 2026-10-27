#!/usr/bin/env python3
"""Where an audit's wall clock went, per agent, from a desk events.jsonl.

    python3 timing.py runs/<id>/<stamp>/events.jsonl [--json out.json]

Card time is board work (a `TaskDispatched` run from `running` to its terminal
status); lead time is the lead's chat turns; idle is wall clock with neither a
card nor a lead turn in flight (the desk waiting on an operator nudge). Cards
that ran concurrently overlap, so per-agent totals can exceed the wall clock.
"""

from __future__ import annotations

import argparse
import collections
import json
from pathlib import Path


def analyse(events_path: Path) -> dict:
    rows = [
        json.loads(line)
        for line in events_path.read_text().splitlines()
        if line.strip()
    ]
    if not rows:
        return {}
    start, end = rows[0]["at_millis"], rows[-1]["at_millis"]
    assignee: dict[str, str] = {}
    running: dict[str, int] = {}
    turn_open: dict[str, tuple[str, int]] = {}
    cards: dict[str, list[dict]] = collections.defaultdict(list)
    turns: dict[str, list[float]] = collections.defaultdict(list)
    busy: list[tuple[int, int]] = []
    for row in rows:
        e, at = row["event"], row["at_millis"]
        kind = e.get("kind")
        if kind == "TaskCardChanged" and e.get("assignee"):
            assignee[e["task_id"]] = e["assignee"]
        elif kind == "DeskTaskCompleted":
            assignee.setdefault(e["task_id"], e.get("desk") or "?")
        elif kind == "RunStatusChanged" and e.get("task_id"):
            if e.get("to") == "running":
                running[e["task_id"]] = at
            elif e.get("to") in {"succeeded", "failed"} and e["task_id"] in running:
                began = running.pop(e["task_id"])
                busy.append((began, at))
                cards[e["task_id"]].append(
                    {"minutes": (at - began) / 60000, "status": e["to"]}
                )
        elif kind == "TurnStarted" and e.get("agent_id") and not e.get("task_id"):
            turn_open[e["turn_id"]] = (e["agent_id"], at)
        elif kind in {"TurnSettled", "TurnFailed"} and e.get("turn_id") in turn_open:
            agent, began = turn_open.pop(e["turn_id"])
            busy.append((began, at))
            turns[agent].append((at - began) / 60000)

    busy.sort()
    covered, cur = 0, None
    for s, e in busy:
        if cur is None or s > cur[1]:
            if cur:
                covered += cur[1] - cur[0]
            cur = [s, e]
        else:
            cur[1] = max(cur[1], e)
    if cur:
        covered += cur[1] - cur[0]

    per_agent: dict[str, dict] = {}
    for task, attempts in cards.items():
        agent = assignee.get(task, "?")
        slot = per_agent.setdefault(
            agent, {"cards": 0, "card_minutes": 0.0, "longest_card": 0.0, "failed": 0}
        )
        for a in attempts:
            slot["cards"] += 1
            slot["card_minutes"] += a["minutes"]
            slot["longest_card"] = max(slot["longest_card"], a["minutes"])
            slot["failed"] += a["status"] == "failed"
    for agent, durations in turns.items():
        slot = per_agent.setdefault(
            agent, {"cards": 0, "card_minutes": 0.0, "longest_card": 0.0, "failed": 0}
        )
        slot["turns"] = len(durations)
        slot["turn_minutes"] = sum(durations)
    return {
        "wall_minutes": (end - start) / 60000,
        "idle_minutes": (end - start - covered) / 60000,
        "per_agent": per_agent,
    }


def render(stats: dict) -> str:
    if not stats:
        return "no events"
    lines = [
        f"wall clock {stats['wall_minutes']:.0f} min; idle (nothing running) {stats['idle_minutes']:.0f} min",
        "",
        "| agent | cards | card min | longest card | failed | turns | turn min |",
        "|---|---|---|---|---|---|---|",
    ]
    ordered = sorted(
        stats["per_agent"].items(),
        key=lambda kv: -(kv[1]["card_minutes"] + kv[1].get("turn_minutes", 0)),
    )
    for agent, s in ordered:
        lines.append(
            f"| {agent} | {s['cards']} | {s['card_minutes']:.0f} | {s['longest_card']:.0f} | {s['failed']} | "
            f"{s.get('turns', 0)} | {s.get('turn_minutes', 0):.0f} |"
        )
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("events", type=Path)
    ap.add_argument("--json", type=Path)
    args = ap.parse_args()
    stats = analyse(args.events)
    print(render(stats))
    if args.json:
        args.json.write_text(json.dumps(stats, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
