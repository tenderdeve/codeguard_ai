"""Minimal ACP client: one agent process per seat, JSON-RPC over stdio."""

from __future__ import annotations

import asyncio
import json
import os
from dataclasses import dataclass, field
from pathlib import Path

CLAUDE_ACP = Path.home() / (
    ".npm/_npx/b555b4fead8494dc/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js"
)


def claude_command() -> list[str]:
    if CLAUDE_ACP.exists():
        return ["node", str(CLAUDE_ACP)]
    return ["npx", "-y", "@agentclientprotocol/claude-agent-acp"]


def codex_command() -> list[str]:
    return ["npx", "-y", "@agentclientprotocol/codex-acp"]


def plan_env() -> dict[str, str]:
    """Seats run on the user's own Claude/ChatGPT login, never an API key."""
    env = dict(os.environ)
    for key in ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY", "CLAUDECODE"):
        env.pop(key, None)
    return env


@dataclass
class TurnResult:
    text: str
    stop_reason: str
    tool_calls: list[str] = field(default_factory=list)


class Seat:
    def __init__(self, name: str, command: list[str], log_dir: Path,
                 env: dict[str, str] | None = None) -> None:
        self.name = name
        self.command = command
        self.env_extra = env or {}
        self.log = (log_dir / f"acp-{name}.jsonl").open("a")
        self.proc: asyncio.subprocess.Process | None = None
        self.session_id: str | None = None
        self.model: str | None = None
        self.cost = 0.0
        self._session: dict = {}
        self._next_id = 0
        self._pending: dict[int, asyncio.Future] = {}
        self._chunks: list[str] = []
        self._tools: list[str] = []
        self._reader: asyncio.Task | None = None

    async def start(self, cwd: Path, mcp_servers: list[dict], model_hint: str | None,
                    meta: dict | None = None) -> None:
        self.proc = await asyncio.create_subprocess_exec(
            *self.command,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=self.log,
            env={**plan_env(), **self.env_extra},
            limit=1 << 24,
        )
        self._reader = asyncio.create_task(self._read_loop())
        await self.request(
            "initialize",
            {
                "protocolVersion": 1,
                "clientCapabilities": {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False},
            },
        )
        params = {"cwd": str(cwd), "mcpServers": mcp_servers}
        if meta:
            params["_meta"] = meta
        session = await self.request("session/new", params)
        self.session_id = session["sessionId"]
        self._session = session
        if model_hint:
            await self._set_model(session, model_hint)

    async def _set_model(self, session: dict, hint: str) -> None:
        values: list[str] = []
        for option in session.get("configOptions") or []:
            if option.get("id") == "model":
                for opt in option.get("options") or []:
                    for item in opt.get("options", [opt]):
                        if isinstance(item, dict) and item.get("value"):
                            values.append(item["value"])
        models = session.get("models") or {}
        values += [m.get("modelId") for m in models.get("availableModels") or [] if m.get("modelId")]
        match = next((v for v in values if hint.lower() in v.lower()), None)
        if match is None:
            raise RuntimeError(f"{self.name}: no model matching {hint!r} in {values}")
        await self.request(
            "session/set_config_option",
            {"sessionId": self.session_id, "configId": "model", "value": match},
        )
        self.model = match

    async def cancel(self) -> None:
        """Ask the agent to stop the running turn (ACP session/cancel notification)."""
        await self._write({"jsonrpc": "2.0", "method": "session/cancel",
                           "params": {"sessionId": self.session_id}})

    async def switch_model(self, hint: str) -> None:
        await self._set_model(self._session, hint)

    async def prompt(self, text: str, timeout: float = 1800) -> TurnResult:
        self._chunks, self._tools = [], []
        result = await asyncio.wait_for(
            self.request(
                "session/prompt",
                {"sessionId": self.session_id, "prompt": [{"type": "text", "text": text}]},
            ),
            timeout,
        )
        return TurnResult("".join(self._chunks).strip(), result.get("stopReason", "?"), list(self._tools))

    async def request(self, method: str, params: dict) -> dict:
        self._next_id += 1
        mid = self._next_id
        future = asyncio.get_running_loop().create_future()
        self._pending[mid] = future
        await self._write({"jsonrpc": "2.0", "id": mid, "method": method, "params": params})
        return await future

    async def _write(self, message: dict) -> None:
        self.log.write(json.dumps({"dir": "out", **message}) + "\n")
        self.log.flush()
        self.proc.stdin.write((json.dumps(message) + "\n").encode())
        await self.proc.stdin.drain()

    async def _read_loop(self) -> None:
        while line := await self.proc.stdout.readline():
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            self.log.write(json.dumps({"dir": "in", **message}) + "\n")
            self.log.flush()
            if "method" in message and "id" in message:
                await self._answer(message)
            elif "method" in message:
                self._notify(message)
            elif (future := self._pending.pop(message.get("id"), None)) and not future.done():
                if "error" in message:
                    future.set_exception(RuntimeError(f"{self.name}: {message['error']}"))
                else:
                    future.set_result(message.get("result") or {})
        for future in self._pending.values():
            if not future.done():
                future.set_exception(RuntimeError(f"{self.name}: agent process exited"))

    def _notify(self, message: dict) -> None:
        if message["method"] != "session/update":
            return
        update = message["params"].get("update", {})
        kind = update.get("sessionUpdate")
        if kind == "agent_message_chunk":
            content = update.get("content") or {}
            if content.get("type") == "text":
                self._chunks.append(content.get("text", ""))
        elif kind == "usage_update" and isinstance(update.get("cost"), dict):
            self.cost = max(self.cost, float(update["cost"].get("amount") or 0))
        elif kind == "tool_call":
            self._tools.append(update.get("title") or update.get("kind") or "tool")

    async def _answer(self, message: dict) -> None:
        if message["method"] == "session/request_permission":
            options = message["params"].get("options") or []
            pick = next(
                (o for o in options if o.get("kind") == "allow_once"),
                next((o for o in options if str(o.get("kind", "")).startswith("allow")), None),
            )
            outcome = (
                {"outcome": "selected", "optionId": pick["optionId"]} if pick else {"outcome": "cancelled"}
            )
            await self._write({"jsonrpc": "2.0", "id": message["id"], "result": {"outcome": outcome}})
            return
        await self._write(
            {"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": message["method"]}}
        )

    async def close(self) -> None:
        if self.proc and self.proc.returncode is None:
            self.proc.terminate()
            try:
                await asyncio.wait_for(self.proc.wait(), 10)
            except asyncio.TimeoutError:
                self.proc.kill()
        if self._reader:
            self._reader.cancel()
        self.log.close()
