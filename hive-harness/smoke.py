"""Smoke test: one ACP Claude seat reads and posts to the room."""

import asyncio
import sys
from pathlib import Path

from hive.acp import Seat, claude_command, codex_command
from hive.room import Room, serve


async def main(model: str) -> int:
    codex = model == "codex"
    out = Path("runs/smoke")
    out.mkdir(parents=True, exist_ok=True)
    room = Room(out / "room.jsonl")
    server = serve(room)
    url = f"http://127.0.0.1:{server.server_address[1]}/mcp"
    token = room.add_seat("tester")
    room.append("brief", "brief", "Smoke test brief: say hello.")
    seat = Seat("tester", codex_command() if codex else claude_command(), out)
    try:
        await seat.start(
            Path.cwd(),
            [{"type": "http", "name": "room", "url": url,
              "headers": [{"name": "Authorization", "value": f"Bearer {token}"}]}],
            "6-astra" if codex else model,
        )
        print("model:", seat.model)
        turn = await seat.prompt(
            "Call the room_read tool, then call room_post with body 'hello from the tester seat'. "
            "Then reply with the seq number room_post returned."
        )
        print("stop:", turn.stop_reason, "| tools:", turn.tool_calls)
        print("reply:", turn.text[:300])
        posts = [e for e in room.events if e.kind == "post"]
        print("room posts:", [(e.seat, e.body) for e in posts])
        return 0 if posts and posts[0].seat == "tester" else 1
    finally:
        await seat.close()
        server.shutdown()


if __name__ == "__main__":
    sys.exit(asyncio.run(main(sys.argv[1] if len(sys.argv) > 1 else "sonnet")))
