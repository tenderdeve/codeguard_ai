"""Run one hive episode against a target directory.

    python3 run_episode.py targets/toyvault "Audit ToyVault.sol" [--codex]
"""

import argparse
import asyncio
from pathlib import Path

from hive.conductor import Episode, SeatSpec


def main() -> None:
    p = argparse.ArgumentParser()
    p.add_argument("target", type=Path)
    p.add_argument("task")
    p.add_argument("--reviewers", type=int, default=3)
    p.add_argument("--reviewer-model", default="sonnet")
    p.add_argument("--codex", action="store_true", help="make the last reviewer a Codex seat")
    p.add_argument("--max-ticks", type=int, default=8)
    args = p.parse_args()

    specs = [SeatSpec("lead", "lead", model="opus"), SeatSpec("host", "host", model="sonnet")]
    for i in range(1, args.reviewers + 1):
        codex = args.codex and i == args.reviewers
        specs.append(SeatSpec(f"reviewer{i}", "reviewer", "codex" if codex else "claude",
                              "gpt-5.5" if codex else args.reviewer_model))
    specs.append(SeatSpec("prover", "prover", model="opus"))
    out = asyncio.run(Episode(args.target.resolve(), args.task, specs, Path("runs").resolve(),
                              max_ticks=args.max_ticks).run())
    print(f"run: {out}")


if __name__ == "__main__":
    main()
