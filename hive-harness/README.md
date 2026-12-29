# hive-harness

Local multi-agent harness. Every agent is an ACP session on the user's own
subscription (Claude Code via `claude-agent-acp`, Codex via `codex-acp`). No
inference API key is used anywhere: the coordinator's judgement calls are made by
a Claude seat too.

## Roles

| Seat | Default | Job |
|---|---|---|
| lead | Claude Opus | splits the task into slices, writes the final report |
| host | Claude Sonnet | picks who speaks next and when the discussion stops (JSON only) |
| reviewer1..N | Claude Sonnet (or Codex) | audit a slice, post findings, challenge others |
| prover | Claude Opus | writes and runs Foundry tests for disputed claims |

## How seats talk

Seats never message each other directly. The harness runs a room (`hive/room.py`),
an HTTP MCP server with two tools, `room_read` and `room_post`. Each seat gets its
own bearer token in `session/new.mcpServers`, so the room knows who is posting.

The harness owns turn-taking: a seat only acts when the conductor sends it a
`session/prompt`. Room content is rendered as `<room_event>` data blocks.

## Episode

1. lead: plan JSON (`brief`, `assignments`)
2. blind round: every reviewer audits its slice in parallel; the room hides other
   reviewers' posts until all have posted
3. discussion: host reads the room, returns `{"next", "instructions", "stop"}`;
   the conductor prompts those seats in parallel; repeat until stop or the cap.
   Two invalid host replies in a row fall back to round robin.
4. lead: reads the whole room and writes `report.md`

Artifacts per run under `runs/<stamp>/`: `room.jsonl` (append-only transcript),
`timeline.json` (turns, host decisions, timings), `acp-<seat>.jsonl` (raw ACP
traffic), `report.md`.

## Run

    python3 run_episode.py targets/toyvault "Security-audit ToyVault.sol" --max-ticks 6
    python3 smoke.py sonnet        # one seat, room round trip
