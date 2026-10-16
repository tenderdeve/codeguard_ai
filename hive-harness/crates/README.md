# hive (Rust port)

The Python prototype under `hive/` is the spec; it stays in place until the port
reaches parity.

## Ported

| Crate | From | Notes |
|---|---|---|
| `hive-acp` | `hive/acp.py` | Hand-rolled ACP client on tokio. Agent runs in its own process group; close, drop and a timed-out turn kill the whole tree. Timeout sends `session/cancel` and waits `cancel_grace`; a seat that ends the turn stays usable, one that does not is killed. Frame log redacts `Authorization`/`Bearer` values and secret-looking keys. API keys scrubbed from the env, including per-seat overrides. |
| `hive-room` | `hive/room.py` | Room served over streamable HTTP MCP via `rmcp` (stateless, JSON responses). Same tools and paging. Fixes: the brief stays visible in the blind round (visibility is by kind); `answer`/`pass` clear only the objections named by `re`, or else those from seats in `to`; seats cannot post `brief`/`system`/`host` kinds; every read is one lock acquisition. |
| `hive-fake-agent` | — | Scripted ACP agent for tests (echo, hang, grandchild, permission, room calls, env, stderr). |

`cargo test --workspace` runs everything with no agent CLI, login or network.

## Known gaps

Found in review, deliberately left for later:

- **Seq gaps leak hidden-post counts in the blind round.** Seqs are global, so a blind
  seat that sees seq 4 then seq 7 knows two hidden events landed in between.
- **Objections to blind seats stay invisible until reveal.** An `object` addressed to a
  seat that is still blind is hidden from it like any other peer post, so it cannot
  answer until the round opens.
- **External cancel while a prompt is in flight.** `Seat::prompt` takes `&mut self`, so
  another task cannot call `cancel()` on the same seat mid-turn; only the prompt's own
  timeout cancels.

## Next

1. conductor: episode loop, phases, host decisions, timeline (`hive/conductor.py`)
2. playbook: TOML for seats, roles, cards and prompts instead of Python profiles
3. CLI: `hive run <playbook> <workspace>`
4. `serve-mcp`: expose the room to an outside client
5. bench pack (`hive/bench.py`)
