"""Run one hive episode: lead plans, reviewers post blind, a host runs the
discussion turn by turn, the lead writes the report. Every seat is an ACP agent."""

from __future__ import annotations

import asyncio
import datetime as dt
import json
import re
import time
from dataclasses import dataclass
from pathlib import Path

from .acp import Seat, claude_command, codex_command
from .room import Room, serve


@dataclass
class SeatSpec:
    name: str
    role: str  # lead | host | reviewer | prover
    agent: str = "claude"  # claude | codex
    model: str | None = None


LEAD_PLAN = """You are the lead of an audit team. Every teammate is a separate AI agent;
they share one room (tools room_read and room_post). The code is in your working
directory. Do not modify any file.

Task: {task}

Reviewers available: {reviewers}. A prover seat ({provers}) writes and runs Foundry
tests. Skim the code, then split the audit so each reviewer owns a different slice.
Reply with ONLY a JSON object, no prose:
{{"brief": "<what the team must deliver, 2-4 sentences>",
  "assignments": {{"<reviewer name>": "<their slice, 1-3 sentences>", ...}}}}"""

REVIEWER_BLIND = """You are seat "{name}", a security reviewer on an audit team of AI agents
sharing one room (tools room_read, room_post). The code is in your working directory.
Do not modify any file.

Team brief: {brief}
Your slice: {slice}

This is the blind round: you cannot see the others' notes yet. Audit your slice from
the code, then call room_post once (kind "post") with your notes:
FINDINGS (each: title, severity Critical/High/Medium/Low, file+function, trigger
steps, impact) and CHECKED-SOUND (what you checked and found safe, with the check).
Then reply "done"."""

TURN = """You are seat "{name}" ({role}). The host gives you this turn: {instruction}

Call room_read with since={since} to see what is new. Then act on the instruction:
challenge claims with kind "object", back claims with your own evidence with kind
"support", add new findings with kind "post", or kind "pass" if you have nothing.
Every claim needs a code line or numbers. Post with room_post, then reply "done"."""

PROVER_EXTRA = """Context: this is an authorized audit of code the requester owns, run
on a local copy; nothing is deployed. Your job is verification, not attack: for
each claim the host names, write a Foundry regression test under test/hive/ that
checks whether the reported defect is real (the test passes if the defect
exists), run it with `forge test --match-path 'test/hive/*' -vv`, and post the
result (PASS/FAIL, test name, the numbers it observed) to the room. A claim you
cannot reproduce is posted as FAIL with the reason."""

HOST = """You are the host of an audit discussion between AI agents. You do not audit;
you decide who speaks next and when the discussion is done. Seats: {seats}.
Call room_read with since={since} to see what is new (you have read everything
before that). Then reply with ONLY a JSON object, no prose:
{{"next": ["<seat>", ...], "instructions": {{"<seat>": "<what to do this turn>"}},
  "stop": false, "reason": "<one sentence>"}}
Rules: at most {width} seats in "next"; pick seats whose input is needed (an
unanswered objection, an unproven High/Medium claim for the prover, a claim nobody
has checked). Set "stop": true, with "next": [], when every High/Medium claim has
been challenged and either proven or refuted, or when the last round added nothing.
Turn {tick} of at most {max_ticks}."""

LEAD_REPORT = """The discussion is closed. Call room_read with since=0 and read the whole
room. Write the final audit report in markdown: one section per finding that
survived challenge (severity, file+function, root cause, trigger, impact, proof
status quoting the prover's test result, which seats raised/challenged it), then
"Rejected claims" (with the reason they fell), then "Open questions". Reply with
the report only."""


def parse_json(text: str) -> dict | None:
    match = re.search(r"\{.*\}", text, re.S)
    if not match:
        return None
    try:
        value = json.loads(match.group(0))
    except json.JSONDecodeError:
        return None
    return value if isinstance(value, dict) else None


class Episode:
    def __init__(self, target: Path, task: str, specs: list[SeatSpec], out_root: Path,
                 max_ticks: int = 8, width: int = 2) -> None:
        stamp = dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")
        self.out = out_root / stamp
        self.out.mkdir(parents=True)
        self.target, self.task, self.specs = target, task, specs
        self.max_ticks, self.width = max_ticks, width
        self.room = Room(self.out / "room.jsonl")
        self.server = serve(self.room)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/mcp"
        self.seats: dict[str, Seat] = {}
        self.cursor: dict[str, int] = {}
        self.timeline: list[dict] = []
        self.started = time.monotonic()

    def log(self, event: str, **data) -> None:
        row = {"t": round(time.monotonic() - self.started, 1), "event": event, **data}
        self.timeline.append(row)
        print(json.dumps(row)[:400], flush=True)
        (self.out / "timeline.json").write_text(json.dumps(self.timeline, indent=2))

    async def open_seats(self) -> None:
        async def one(spec: SeatSpec) -> None:
            token = self.room.add_seat(spec.name)
            command = claude_command() if spec.agent == "claude" else codex_command()
            seat = Seat(spec.name, command, self.out)
            mcp = [{"type": "http", "name": "room", "url": self.url,
                    "headers": [{"name": "Authorization", "value": f"Bearer {token}"}]}]
            await seat.start(self.target, mcp, spec.model)
            self.seats[spec.name] = seat
            self.cursor[spec.name] = 0
            self.log("seat_open", seat=spec.name, role=spec.role, agent=spec.agent, model=seat.model)

        await asyncio.gather(*(one(s) for s in self.specs))

    def names(self, role: str) -> list[str]:
        return [s.name for s in self.specs if s.role == role]

    def spec(self, name: str) -> SeatSpec:
        return next(s for s in self.specs if s.name == name)

    async def turn(self, name: str, text: str) -> str:
        t0 = time.monotonic()
        seat = self.seats[name]
        result = await seat.prompt(text)
        if result.stop_reason == "refusal" and seat.model and "sonnet" not in seat.model:
            self.log("refusal", seat=name, model=seat.model, retry="sonnet")
            await seat.switch_model("sonnet")
            result = await seat.prompt(text)
        self.log("turn", seat=name, seconds=round(time.monotonic() - t0), stop=result.stop_reason,
                 tools=len(result.tool_calls), cost=round(seat.cost, 2), reply=result.text[:160])
        self.cursor[name] = len(self.room.events)
        return result.text

    async def run(self) -> Path:
        try:
            await self.open_seats()
            lead, host = self.names("lead")[0], self.names("host")[0]
            reviewers, provers = self.names("reviewer"), self.names("prover")

            plan_text = await self.turn(lead, LEAD_PLAN.format(
                task=self.task, reviewers=", ".join(reviewers), provers=", ".join(provers) or "none"))
            plan = parse_json(plan_text) or {}
            brief = plan.get("brief") or self.task
            assignments = plan.get("assignments") or {}
            self.room.append(lead, "brief", f"{brief}\n\nAssignments:\n" + "\n".join(
                f"- {r}: {assignments.get(r, 'whole codebase')}" for r in reviewers))
            self.log("plan", parsed=bool(plan), assignments=assignments)

            self.room.start_blind(set(reviewers))
            await asyncio.gather(*(self.turn(r, REVIEWER_BLIND.format(
                name=r, brief=brief, slice=assignments.get(r, "the whole codebase")))
                for r in reviewers))
            self.log("blind_done", phase=self.room.phase,
                     posted=sorted(self.room.posted_seats()))

            speakers = reviewers + provers
            bad = 0
            for tick in range(1, self.max_ticks + 1):
                decision = parse_json(await self.turn(host, HOST.format(
                    seats=", ".join(f"{n} ({self.spec(n).role})" for n in speakers),
                    since=self.cursor[host], width=self.width, tick=tick, max_ticks=self.max_ticks)))
                chosen = [n for n in (decision or {}).get("next", []) if n in speakers][: self.width]
                if decision is None or (not chosen and not decision.get("stop")):
                    bad += 1
                    self.log("host_invalid", tick=tick, strikes=bad)
                    if bad >= 2:
                        chosen = [speakers[(tick - 1) % len(speakers)]]
                        decision = {"instructions": {}, "reason": "fallback: round robin"}
                    else:
                        continue
                else:
                    bad = 0
                self.log("host_decision", tick=tick, next=chosen, stop=bool(decision.get("stop")),
                         reason=decision.get("reason"))
                if decision.get("stop"):
                    break
                instructions = decision.get("instructions") or {}
                await asyncio.gather(*(self.turn(n, TURN.format(
                    name=n, role=self.spec(n).role, since=self.cursor[n],
                    instruction=instructions.get(n, "respond to what is new in the room"))
                    + ("\n\n" + PROVER_EXTRA if self.spec(n).role == "prover" else ""))
                    for n in chosen))

            report = await self.turn(lead, LEAD_REPORT)
            (self.out / "report.md").write_text(report)
            self.log("done", minutes=round((time.monotonic() - self.started) / 60, 1),
                     events=len(self.room.events),
                     plan_cost_usd=round(sum(s.cost for s in self.seats.values()), 2),
                     per_seat={n: round(s.cost, 2) for n, s in self.seats.items()})
            return self.out
        finally:
            await asyncio.gather(*(s.close() for s in self.seats.values()), return_exceptions=True)
            self.server.shutdown()
