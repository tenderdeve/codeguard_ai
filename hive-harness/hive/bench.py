"""Run a hack-bench incident through the hive harness.

Reuses benchmarks/hack-bench/run.py for the export, the blind bridge, preflight,
the facet and refuter briefs, and grading, so scores compare with `run.py hive`.
Seats get no built-in tools, no user settings and no user MCP servers: only the
room and the incident's bridge, same as the headless bench seats.

    <benchvenv>/python -m hive.bench <incident.toml> [--port 8921] [--max-ticks 6]
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

from .conductor import Episode, Profile, SeatSpec

HACKBENCH = Path.home() / "Work/ai-auditor-hive-facets/benchmarks/hack-bench"
sys.path.insert(0, str(HACKBENCH))
import run as hb  # noqa: E402

ROOM_NOTE = """

--- Team setup ---
You are seat "{name}" on a team of AI agents that share one room (tools room_read and
room_post). Instead of a final message, post your notes (same sections) with
room_post, kind "post". Then reply "done"."""

PROVER_BENCH = """Context: this is an authorized audit of code the requester owns, run on a
local copy; nothing is deployed. Your job is verification. For each claim the host
names: call match_historical_exploits with a plain-language hypothesis of the bug
class; write a Foundry test under test/auditagent/proof-of-code/ with
create_proof_of_code_and_test that passes only if the defect exists (deploy local
mocks; no mainnet fork); for any claim that would rank Critical/High, call
verify_finding. Post each result to the room addressed to the claim's author: PASS or
FAIL, the test name, whether it genuinely executed, the numbers it observed, the
precedent echo. A claim you cannot reproduce is FAIL with the reason."""

LEAD_BENCH = """The discussion is closed. The room holds the reviewers' blind notes, their
cross-review (objections, support, answers) and the prover's test results: call
room_read with since=0 (page by page until it says END) and read all of it. Proofs already written are under
test/auditagent/proof-of-code/. You may write more proofs for strong candidates
nobody proved.

Now act as the final reviewer and write the report under these rules:

{refute}"""


CARDS = Path(__file__).parent / "cards"

COVERAGE = """Before the room opens, finish your coverage. Look at the coverage table you built
(contract x class x named sub-case). For every cell you marked "not reached", or
marked sound without naming the exact sub-case you ran, work it now against the
code. Then post an ADDENDUM with room_post (kind "post"): new FOUND and LEADS, and
corrected CHECKED-SOUND lines, each naming the sub-case run and the line read.
Cells still not reached are listed as NOT REACHED, never as sound. Reply "done"."""


def card(spec_name: str, role: str) -> str | None:
    """Role card: common reviewer card + the slice card, or the role's own card."""
    parts = []
    if role == "reviewer":
        parts.append(CARDS / "reviewer.md")
        base = spec_name.rstrip("0123456789")
        parts.append(CARDS / f"reviewer-{base}.md")
    else:
        parts.append(CARDS / f"{role}.md")
    text = "\n\n".join(p.read_text() for p in parts if p.exists())
    return text or None


def codex_home() -> Path:
    """The bench's isolated Codex home: no network, no web search, no memories."""
    home = hb.CODEX_HOME
    home.mkdir(mode=0o700, parents=True, exist_ok=True)
    (home / "config.toml").write_text((hb.SANDBOX / "codex-config.toml").read_text())
    auth = Path.home() / ".codex" / "auth.json"
    if auth.exists():
        shutil.copy(auth, home / "auth.json")
        (home / "auth.json").chmod(0o600)
    return home


def bridge_mcp(env: dict) -> dict:
    return {"type": "http", "name": "codeguard", "url": os.environ["BRIDGE_URL"],
            "headers": [{"name": "Authorization", "value": f"Bearer {env['AUDIT_MCP_BEARER']}"}]}


def locked(denied: tuple[str, ...] = ()) -> dict:
    return {"claudeCode": {"options": {
        "tools": [],
        "settingSources": [],
        "disallowedTools": [f"mcp__codeguard__{t}" for t in denied],
        "extraArgs": {"strict-mcp-config": None},
    }}}


async def main_async(args) -> int:
    incident = tomllib.loads(args.incident.read_text())
    subprocess.run([sys.executable, str(HACKBENCH / "run.py"), "export", str(args.incident)],
                   check=True, cwd=HACKBENCH)
    target = hb.export_dest(incident)
    stamped = Episode.stamp_dir(hb.RUNS / incident["id"])
    run_dir = stamped.with_name(stamped.name + "-acphive")
    run_dir.mkdir(parents=True)
    shutil.copy(args.incident, run_dir / "incident.toml")
    bridge, env = hb.start_bridge(incident, target, args.port, run_dir / "bridge.log")
    try:
        if not hb.print_checks(hb.preflight(incident, target, desk=False)):
            print("preflight failed — not running", file=sys.stderr)
            return 1
        facets = hb.facets()
        specs = [SeatSpec("lead", "lead", model="opus"), SeatSpec("host", "host", model="sonnet")]
        briefs = {}
        for f in facets:
            for k in range(1, args.per_facet + 1):
                name = f["id"] if args.per_facet == 1 else f"{f['id']}{k}"
                specs.append(SeatSpec(name, "reviewer", model=args.reviewer_model, slice=f["name"]))
                briefs[name] = hb.facet_text(incident, f) + ROOM_NOTE.format(name=name)
        specs.append(SeatSpec("prover", "prover", model="opus"))

        if args.skeptic == "claude":
            specs.append(SeatSpec("skeptic", "skeptic", model="opus"))
        elif args.skeptic == "codex":
            codex_home()
            specs.append(SeatSpec("skeptic", "skeptic", agent="codex", model=args.codex_model,
                                  card=card("skeptic", "skeptic") if args.cards else None,
                                  env={"CODEX_HOME": str(hb.CODEX_HOME)}))

        def meta(spec: SeatSpec) -> dict:
            if spec.role in ("reviewer", "skeptic"):
                m = locked(hb.FACET_DENIED)
            elif spec.role == "prover":
                m = locked(("generate_report",))
            else:
                m = locked()
            text = card(spec.name, spec.role) if args.cards else None
            if text:
                m["systemPrompt"] = {"append": text}
            return m

        refute = hb.refute_text(incident, "(the notes, cross-review and proofs are in the room)")
        profile = Profile(
            blind_text=lambda spec, _brief: briefs[spec.name],
            coverage_text=COVERAGE if args.coverage else None,
            prover_extra=PROVER_BENCH,
            lead_report=LEAD_BENCH.format(refute=refute),
            extra_mcp=lambda spec: [] if spec.role == "host" else [bridge_mcp(env)],
            session_meta=meta,
            brief=f"Audit {incident.get('name', incident['id'])}: four reviewers each own one "
                  "slice of the audit checklist, then cross-review, then proofs, then report.",
        )
        episode = Episode(target, profile.brief, specs, run_dir, profile=profile,
                          max_ticks=args.max_ticks, width=args.width)
        meta_json = {"mode": "hive", "harness": "acp", "incident": incident["id"],
                     "target": str(target), "model": "opus", "facet_model": args.reviewer_model, "per_facet": args.per_facet,
                     "cards": args.cards, "skeptic": args.skeptic, "coverage": args.coverage,
                     "bridge_exclude": env["AUDIT_MCP_EXCLUDE"],
                     "precedent_exclude": env["AUDIT_PRECEDENT_EXCLUDE"],
                     "checklist_sha256": hb.checklist_sha256()}
        (run_dir / "run.json").write_text(json.dumps(meta_json, indent=2))
        await episode.run()
    finally:
        bridge.terminate()

    timeline = json.loads((run_dir / "timeline.json").read_text())
    done = next((r for r in reversed(timeline) if r["event"] == "done"), {})
    meta_json.update(duration_minutes=done.get("minutes"), total_cost_usd=done.get("plan_cost_usd"),
                     num_turns=sum(1 for r in timeline if r["event"] == "turn"), exit_code=0,
                     interaction=done.get("interaction"))
    (run_dir / "run.json").write_text(json.dumps(meta_json, indent=2))
    for log in run_dir.glob("acp-*.jsonl"):
        shutil.copy(log, run_dir / f"transcript-{log.stem.removeprefix('acp-')}.jsonl")
    rows = [json.loads(line) for line in (run_dir / "room.jsonl").read_text().splitlines()]
    (run_dir / "hive.md").write_text("\n\n".join(
        f"### Reviewer: {r['seat']}\n\n{r['body']}" for r in rows
        if r["kind"] == "post" and r["seat"] in briefs))
    args.run_dir = run_dir
    return hb.cmd_collect(args)


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("incident", type=Path)
    p.add_argument("--port", type=int, default=8921)
    p.add_argument("--max-ticks", type=int, default=6)
    p.add_argument("--width", type=int, default=2)
    p.add_argument("--reviewer-model", default="sonnet")
    p.add_argument("--per-facet", type=int, default=1, help="independent blind reviewers per slice")
    p.add_argument("--cards", action="store_true", help="give every seat its role card (hive/cards)")
    p.add_argument("--skeptic", choices=["claude", "codex"], help="add a skeptic seat")
    p.add_argument("--codex-model", default="6-astra", help="substring of the Codex model id (gpt-6-astra)")
    p.add_argument("--coverage", action="store_true", help="second blind pass over unreached cells")
    return asyncio.run(main_async(p.parse_args()))


if __name__ == "__main__":
    sys.exit(main())
