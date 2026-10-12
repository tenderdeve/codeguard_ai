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

        def meta(spec: SeatSpec) -> dict:
            if spec.role == "reviewer":
                return locked(hb.FACET_DENIED)
            if spec.role == "prover":
                return locked(("generate_report",))
            return locked()

        refute = hb.refute_text(incident, "(the notes, cross-review and proofs are in the room)")
        profile = Profile(
            blind_text=lambda spec, _brief: briefs[spec.name],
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
    return asyncio.run(main_async(p.parse_args()))


if __name__ == "__main__":
    sys.exit(main())
