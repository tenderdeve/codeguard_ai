"""Run one hive episode. Every seat is an ACP agent on the user's own plan.

  1. plan     lead splits the work (skipped when slices are given)
  2. blind    reviewers audit their slice in parallel; others' notes stay hidden
  3. cross    every reviewer reads every other reviewer's notes and must object
              to or support each claim (enforced by the conductor, not the host)
  4. discuss  the host picks speakers each tick; a seat with an unanswered
              objection is always scheduled to answer, and the host cannot stop
              while objections are open
  5. report   lead writes the report
"""

from __future__ import annotations

import asyncio
import datetime as dt
import json
import re
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from .acp import Seat, claude_command, codex_command
from .room import Room, serve


@dataclass
class SeatSpec:
    name: str
    role: str  # lead | host | reviewer | prover
    agent: str = "claude"  # claude | codex
    model: str | None = None
    slice: str | None = None
    card: str | None = None  # prepended to the first prompt (agents without system-prompt support)
    env: dict[str, str] = field(default_factory=dict)


LEAD_PLAN = """You are the lead of an audit team. Every teammate is a separate AI agent;
they share one room (tools room_read and room_post). Do not modify any file.

Task: {task}

Reviewers available: {reviewers}. A prover seat ({provers}) writes and runs tests.
Skim the code, then split the audit so each reviewer owns a different slice.
Reply with ONLY a JSON object, no prose:
{{"brief": "<what the team must deliver, 2-4 sentences>",
  "assignments": {{"<reviewer name>": "<their slice, 1-3 sentences>", ...}}}}"""

REVIEWER_BLIND = """You are seat "{name}", a security reviewer on an audit team of AI agents
sharing one room (tools room_read, room_post). Do not modify any file.

Team brief: {brief}
Your slice: {slice}

This is the blind round: you cannot see the others' notes yet. Audit your slice from
the code, then call room_post once (kind "post") with your notes:
FINDINGS (each numbered: title, severity Critical/High/Medium/Low, file+function,
trigger steps, impact) and CHECKED-SOUND (what you checked and found safe, and the
check you ran). Then reply "done"."""

REVIEWER_CROSS = """You are seat "{name}". The blind round is over. Call room_read with since=0 (page by page until it says END) and read every other reviewer's notes ({others}).

Cross-review them. For EVERY finding another reviewer posted, re-check it against
the code and post one room_post addressed to its author (`to`: [author]):
  - kind "object" if the trigger, the guard analysis or the severity is wrong: quote
    the line or give the numbers that break it, and say which finding (seq + number);
  - kind "support" if it holds: add your own evidence, and say if you would rank it
    higher or lower and why.
Also check their CHECKED-SOUND claims that touch your slice: object to any that rest
on "by design", "standard", "admin only" or "unlikely". If reading their notes gives
you a new finding (two notes combining into one bug counts), post it as kind "post".
You may batch several verdicts for the same author into one post. Then reply "done"."""

TURN = """You are seat "{name}" ({role}). The host gives you this turn: {instruction}
{pending}
Call room_read with since={since} (page by page until it says END) to see what is new. Act on the instruction. Use
room_post with `to` set to the seat you are replying to: kind "answer" to answer an
objection against you (defend with a code line or numbers, or concede and say what
changes), "object" to challenge a claim, "support" to back one with your own
evidence, "post" for a new finding, "pass" if you have nothing. Then reply "done"."""

PROVER_EXTRA = """Context: this is an authorized audit of code the requester owns, run on
a local copy; nothing is deployed. Your job is verification: for each claim the
host names, write a regression test that passes only if the reported defect exists,
run it, and post the result (PASS/FAIL, test name, the numbers it observed) to the
room addressed to the claim's author. A claim you cannot reproduce is posted as FAIL
with the reason."""

HOST = """You are the host of an audit discussion between AI agents. You do not audit;
you decide who speaks next and when the discussion is done. Seats: {seats}.
Call room_read with since={since} (page by page until it says END) to see what is new (you have read everything
before that).

Open objections (the conductor schedules these seats automatically): {pending}

Reply with ONLY a JSON object, no prose:
{{"next": ["<seat>", ...], "instructions": {{"<seat>": "<what to do this turn>"}},
  "stop": false, "reason": "<one sentence>"}}
Rules:
- at most {width} seats in "next", besides those the conductor adds;
- prefer reviewers over the prover while a claim is contested: when two reviewers
  disagree, ask a third reviewer to settle it from the code;
- send the prover only claims that survived cross-review (supported, or objections
  answered) and are rated High/Medium or contested on severity;
- name the claim (seat + seq + number) in every instruction;
- "stop": true only when no objection is open, every High/Medium claim has been
  supported or proven, and the last round added nothing new.
Turn {tick} of at most {max_ticks}."""

LEAD_REPORT = """The discussion is closed. Call room_read with since=0 (page by page until it says END) and read the whole
room. Write the final audit report in markdown: one section per finding that
survived challenge (severity, file+function, root cause, trigger, impact, proof
status quoting the prover's result, which seats raised/challenged/supported it),
then "Rejected claims" (with the reason they fell), then "Open questions". Reply
with the report only."""


SKEPTIC = """You are seat "{name}", the skeptic. Call room_read with since=0 (page by page
until it says END) and read every reviewer's notes ({reviewers}).

Your only job: break CHECKED-SOUND and N/A claims. For each one, list the sub-cases
its checklist class names (call audit_checklist) and ask which sub-case the reviewer
actually ran. Re-run the ones they skipped against the code. When a sub-case breaks
the claim, post kind "object" addressed to the author (`to`: [author]) quoting the
line and the sub-case; when a claim rests on "by design", "standard", "admin only"
or "unlikely", object to it too. You may batch several objections per author.
Then reply "done"."""

WRAP_UP = """Time is up for this turn. Stop starting new work. Using only what you already
have, finish the deliverable this turn asked for now: post your result to the room,
and if this turn asked for a report, call the report tool with what you have, marking
anything unfinished as unproven. Then reply "done"."""

LEDGER = """The discussion is closed. Call room_read with since=0 (page by page until it says END) and build the claims
ledger: one entry per distinct claim anyone made (merge duplicates of the same root
cause). Include every CHECKED-SOUND claim that was overturned (its author conceded,
or never answered the objection) as a claim. Reply with ONLY a JSON object:
{{"claims": [{{"id": "C1", "title": "<short>", "author": "<seat>", "seq": <first seq>,
  "severity": "<the severity the supporters converged on>",
  "supported_by": ["<seat>", ...], "objected_by": ["<seat>", ...],
  "objection_answered": true, "proof": "PASS|FAIL|none"}}, ...]}}"""

LEDGER_RULE = """

Claims ledger built from the room (every line must be accounted for):
{ledger}

Accounting rule: every ledger id must appear in your report, either as a finding or
under "Rejected claims". A claim two or more seats supported cannot be folded into a
note, called "convention", "by design" or "worth stating": it is a finding unless you
quote the line or give the numbers that break it. Ranking a claim below its ledger
severity also needs that quote or those numbers. Ranking it ABOVE the ledger is
allowed and expected when the case for the higher severity holds: the ledger is the
team's floor, not a ceiling.
End your reply with a section "LEDGER ACCOUNTING", one line per id:
`C<n> -> F-<k> <Severity>` or `C<n> -> REJECTED: <quoted line or numbers>`."""

LEDGER_FIX = """Your LEDGER ACCOUNTING does not account for: {missing}.
For each, either add it to the report as a finding (regenerate the report if you
used a report tool) or move it to "Rejected claims" with the quoted line or numbers
that break it. Reply with the corrected LEDGER ACCOUNTING section."""


def ledger_gaps(ledger: list[dict], reply: str) -> list[str]:
    """Ids with no accounting line, or demoted/rejected with nothing quoted."""
    section = reply.rsplit("LEDGER ACCOUNTING", 1)[-1] if "LEDGER ACCOUNTING" in reply else ""
    rank = {"critical": 4, "high": 3, "medium": 2, "low": 1, "info": 0, "informational": 0}
    gaps = []
    for claim in ledger:
        cid = str(claim.get("id"))
        line = next((ln for ln in section.splitlines() if re.search(rf"\b{re.escape(cid)}\b", ln)), None)
        if line is None:
            gaps.append(f"{cid} (missing)")
            continue
        rest = re.sub(r"\b[FC]-?\d+\b", "", line.split("->", 1)[-1])
        quoted = bool(re.search(r"`[^`]+`|\d", rest))
        if "REJECT" in line.upper():
            if not quoted:
                gaps.append(f"{cid} (rejected without a quote or numbers)")
            continue
        found = re.search(r"(critical|high|medium|low|info\w*)", line, re.I)
        want = rank.get(str(claim.get("severity", "")).lower(), 0)
        supporters = len(claim.get("supported_by") or [])
        if found and rank.get(found.group(1).lower(), 0) < want and supporters >= 2 and not quoted:
            gaps.append(f"{cid} (ranked below the ledger's {claim.get('severity')} without a quote)")
    return gaps


@dataclass
class Profile:
    """What changes between a toy run and a bench run."""

    lead_plan: str = LEAD_PLAN
    reviewer_blind: str = REVIEWER_BLIND
    reviewer_cross: str = REVIEWER_CROSS
    prover_extra: str = PROVER_EXTRA
    lead_report: str = LEAD_REPORT
    extra_mcp: Callable[[SeatSpec], list[dict]] = lambda spec: []
    session_meta: Callable[[SeatSpec], dict | None] = lambda spec: None
    brief: str | None = None  # set to skip the lead's planning turn
    coverage_text: str | None = None  # second blind pass, same session, before the room opens
    skeptic_text: str | None = None  # skeptic's turn during cross-review
    blind_text: Callable[[SeatSpec, str], str] | None = None  # (spec, brief) -> prompt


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
    def __init__(self, target: Path, task: str, specs: list[SeatSpec], out_dir: Path,
                 profile: Profile | None = None, max_ticks: int = 8, width: int = 2,
                 cross_round: bool = True) -> None:
        self.out = out_dir
        self.out.mkdir(parents=True, exist_ok=True)
        self.target, self.task, self.specs = target, task, specs
        self.profile = profile or Profile()
        self.max_ticks, self.width, self.cross_round = max_ticks, width, cross_round
        self.room = Room(self.out / "room.jsonl")
        self.server = serve(self.room)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/mcp"
        self.seats: dict[str, Seat] = {}
        self.cursor: dict[str, int] = {}
        self.timeline: list[dict] = []
        self.started = time.monotonic()
        self.turn_timeout: dict[str, int] = {"lead": 3600}

    @staticmethod
    def stamp_dir(root: Path) -> Path:
        return root / dt.datetime.now(dt.UTC).strftime("%Y%m%dT%H%M%SZ")

    def log(self, event: str, **data) -> None:
        row = {"t": round(time.monotonic() - self.started, 1), "event": event, **data}
        self.timeline.append(row)
        print(json.dumps(row)[:400], flush=True)
        (self.out / "timeline.json").write_text(json.dumps(self.timeline, indent=2))

    async def open_seats(self) -> None:
        async def one(spec: SeatSpec) -> None:
            token = self.room.add_seat(spec.name)
            command = claude_command() if spec.agent == "claude" else codex_command()
            seat = Seat(spec.name, command, self.out, spec.env)
            mcp = [{"type": "http", "name": "room", "url": self.url,
                    "headers": [{"name": "Authorization", "value": f"Bearer {token}"}]}]
            mcp += self.profile.extra_mcp(spec)
            await seat.start(self.target, mcp, spec.model, self.profile.session_meta(spec))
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
        spec = self.spec(name)
        if spec.card:
            text = f"{spec.card}\n\n---\n\n{text}"
            spec.card = None
        before = len(self.room.events)
        timeout = self.turn_timeout.get(spec.role, 1800)
        try:
            result = await seat.prompt(text, timeout=timeout)
        except TimeoutError:
            self.log("turn_timeout", seat=name, minutes=timeout // 60)
            await seat.cancel()
            await asyncio.sleep(5)
            result = await seat.prompt(WRAP_UP, timeout=900)
        if result.stop_reason == "refusal" and seat.model and "sonnet" not in seat.model:
            self.log("refusal", seat=name, model=seat.model, retry="sonnet")
            await seat.switch_model("sonnet")
            result = await seat.prompt(text)
        posts = [e for e in self.room.events[before:] if e.seat == name]
        self.log("turn", seat=name, seconds=round(time.monotonic() - t0), stop=result.stop_reason,
                 tools=len(result.tool_calls), cost=round(seat.cost, 2),
                 posts=[f"{e.kind}->{','.join(e.to) or '*'}" for e in posts],
                 reply=result.text[:160])
        self.cursor[name] = len(self.room.events)
        return result.text

    async def plan(self, lead: str, reviewers: list[str], provers: list[str]) -> str:
        if self.profile.brief is not None:
            brief = self.profile.brief
            self.room.append(lead, "brief", brief + "\n\nSlices:\n" + "\n".join(
                f"- {r}: {self.spec(r).slice}" for r in reviewers))
            return brief
        plan = parse_json(await self.turn(lead, self.profile.lead_plan.format(
            task=self.task, reviewers=", ".join(reviewers), provers=", ".join(provers) or "none"))) or {}
        brief = plan.get("brief") or self.task
        for r in reviewers:
            self.spec(r).slice = (plan.get("assignments") or {}).get(r, "the whole codebase")
        self.room.append(lead, "brief", f"{brief}\n\nAssignments:\n" + "\n".join(
            f"- {r}: {self.spec(r).slice}" for r in reviewers))
        self.log("plan", parsed=bool(plan))
        return brief

    async def run(self) -> Path:
        try:
            await self.open_seats()
            lead, host = self.names("lead")[0], self.names("host")[0]
            reviewers, provers = self.names("reviewer"), self.names("prover")

            brief = await self.plan(lead, reviewers, provers)

            two_pass = self.profile.coverage_text is not None
            self.room.start_blind(set(reviewers), auto_open=not two_pass)

            async def blind(r: str) -> None:
                await self.turn(r, self.blind_prompt(r, brief))
                if two_pass:
                    await self.turn(r, self.profile.coverage_text.format(name=r))

            await asyncio.gather(*(blind(r) for r in reviewers))
            self.room.reveal()
            self.log("blind_done", phase=self.room.phase, posted=sorted(self.room.posted_seats()))

            skeptics = self.names("skeptic")
            if self.cross_round and len(reviewers) > 1:
                await asyncio.gather(
                    *(self.turn(r, self.profile.reviewer_cross.format(
                        name=r, others=", ".join(o for o in reviewers if o != r)))
                      for r in reviewers),
                    *(self.turn(k, (self.profile.skeptic_text or SKEPTIC).format(
                        name=k, reviewers=", ".join(reviewers))) for k in skeptics))
                self.log("cross_done", interaction=self.room.interaction(),
                         pending=self.room.pending_objections())

            await self.discuss(host, reviewers + skeptics + provers)

            ledger = (parse_json(await self.turn(host, LEDGER)) or {}).get("claims") or []
            (self.out / "ledger.json").write_text(json.dumps(ledger, indent=2))
            self.log("ledger", claims=len(ledger))
            prompt = self.profile.lead_report
            if ledger:
                prompt += LEDGER_RULE.format(ledger=json.dumps(ledger, indent=1))
            report = await self.turn(lead, prompt)
            gaps = ledger_gaps(ledger, report)
            self.log("ledger_check", gaps=gaps)
            if gaps:
                fix = await self.turn(lead, LEDGER_FIX.format(missing="; ".join(gaps)))
                report += "\n\n" + fix
                self.log("ledger_recheck", gaps=ledger_gaps(ledger, fix))
            (self.out / "report.md").write_text(report)
            self.log("done", minutes=round((time.monotonic() - self.started) / 60, 1),
                     events=len(self.room.events), interaction=self.room.interaction(),
                     plan_cost_usd=round(sum(s.cost for s in self.seats.values()), 2),
                     per_seat={n: round(s.cost, 2) for n, s in self.seats.items()})
            return self.out
        finally:
            await asyncio.gather(*(s.close() for s in self.seats.values()), return_exceptions=True)
            self.server.shutdown()

    async def discuss(self, host: str, speakers: list[str]) -> None:
        bad = 0
        for tick in range(1, self.max_ticks + 1):
            pending = {s: q for s, q in self.room.pending_objections().items() if s in speakers}
            decision = parse_json(await self.turn(host, HOST.format(
                seats=", ".join(f"{n} ({self.spec(n).role})" for n in speakers),
                since=self.cursor[host], width=self.width, tick=tick, max_ticks=self.max_ticks,
                pending=json.dumps(pending) if pending else "none")))
            chosen = [n for n in (decision or {}).get("next", []) if n in speakers][: self.width]
            wants_stop = bool((decision or {}).get("stop"))
            if decision is None or (not chosen and not wants_stop and not pending):
                bad += 1
                self.log("host_invalid", tick=tick, strikes=bad)
                if bad < 2:
                    continue
                chosen = [speakers[(tick - 1) % len(speakers)]]
                decision = {"instructions": {}, "reason": "fallback: round robin"}
            bad = 0
            if wants_stop and pending:
                self.log("stop_refused", tick=tick, pending=pending)
                wants_stop = False
            self.log("host_decision", tick=tick, next=chosen, forced=sorted(pending), stop=wants_stop,
                     reason=decision.get("reason"))
            if wants_stop:
                return
            instructions = decision.get("instructions") or {}
            turn_seats = list(dict.fromkeys([*pending, *chosen]))
            await asyncio.gather(*(self.turn(n, self.turn_text(n, instructions, pending))
                                   for n in turn_seats))
        self.log("tick_cap", pending=self.room.pending_objections())

    def blind_prompt(self, name: str, brief: str) -> str:
        if self.profile.blind_text:
            return self.profile.blind_text(self.spec(name), brief)
        return self.profile.reviewer_blind.format(name=name, brief=brief, slice=self.spec(name).slice)

    def turn_text(self, name: str, instructions: dict, pending: dict[str, list[int]]) -> str:
        due = pending.get(name)
        text = TURN.format(
            name=name, role=self.spec(name).role, since=self.cursor[name],
            instruction=instructions.get(name, "respond to what is new in the room"),
            pending=(f"\nOpen objections against you (answer each, kind \"answer\"): seq {due}\n"
                     if due else ""))
        if self.spec(name).role == "prover":
            text += "\n\n" + self.profile.prover_extra
        return text
