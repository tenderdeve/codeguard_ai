"""Audit MCP bridge — exposes the audit tool plane to an OpenCompany desk.

OpenCompany seats reach tools over a streamable-HTTP JSON-RPC MCP endpoint
declared in ``company.toml``::

    [[mcp_server]]
    name = "codeguard"
    endpoint = "http://127.0.0.1:8900/mcp"
    read_only_tools = ["forge_build", "forge_test"]

The wire contract is taken from OpenCompany's own end-to-end example
(``crates/opencompany-core/examples/team_orchestration_e2e.rs``): a plain JSON
``POST`` carrying a JSON-RPC envelope, a ``Bearer`` credential, and a reply of
``{"jsonrpc": "2.0", "id": ..., "result": ...}``. Unauthenticated calls get a
401, which is what the shipped client expects.

Deliberately dependency-free (stdlib only). The audit tools it fronts are
Foundry binaries, not Python, so the bridge runs without the backend's pod
extras installed. When those extras are available this module is the seam to
widen: ``core.tools.dispatcher.execute_tool(name, input)`` already has the
exact shape ``tools/call`` needs.

Run it::

    AUDIT_MCP_BEARER=<secret> AUDIT_MCP_ROOT=/path/to/repo \\
        python3 -m mcp_bridge.server
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import urllib.error
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

# Matches the version OpenCompany's client negotiates.
MCP_PROTOCOL_VERSION = "2025-11-25"
SERVER_NAME = "codeguard-audit"
SERVER_VERSION = "0.1.0"

# Tool output goes into an agent's context window, so it is capped. Foundry
# traces on a failing test can run to megabytes.
MAX_OUTPUT_CHARS = 40_000
DEFAULT_TIMEOUT_SECS = 300

# Generated proofs live here, under the project's own test root, so `forge test`
# compiles them while they stay separate from the customer's suite.
GENERATED_TESTS_SUBDIR = Path("test/auditagent/proof-of-code")

# Historical-exploit precedent service (the backend's internal endpoint that owns
# Qdrant + embeddings). The bridge stays stdlib-only and just HTTP-calls it; when
# it is unreachable the precedent tool degrades gracefully instead of failing the
# audit (precedent matching is a lead generator, never a hard dependency).
PRECEDENT_SERVICE_URL = os.environ.get(
    "PRECEDENT_SERVICE_URL", "http://127.0.0.1:8000/internal/precedents/match"
)
PRECEDENT_SERVICE_SECRET = os.environ.get("PRECEDENT_SERVICE_SECRET", "")
PRECEDENT_TIMEOUT_SECS = 20

# --------------------------------------------------------------------------
# Safety
# --------------------------------------------------------------------------

# The product promise is that a proof runs on a local chain against code the
# customer submitted — never against a deployed contract. `forge test` is an
# in-process EVM and satisfies that on its own, but a seat can ask for a fork
# by passing flags. Refuse those here, in the bridge, where a seat cannot
# bypass the check by phrasing the request differently.
_NETWORK_FLAG = re.compile(
    r"--(fork-url|rpc-url|fork-block-number|unlocked|broadcast|verify|etherscan-api-key)\b"
    r"|https?://",
    re.IGNORECASE,
)


class ToolError(Exception):
    """A tool refused or failed in a way the agent should see and react to."""


def _reject_network_access(args: list[str]) -> None:
    joined = " ".join(args)
    match = _NETWORK_FLAG.search(joined)
    if match:
        raise ToolError(
            f"Refused: {match.group(0)!r} would reach the network. Proofs run only "
            "on the local in-process EVM, against the submitted code. Drop the flag "
            "and re-run."
        )


def _repo_root() -> Path:
    root = os.environ.get("AUDIT_MCP_ROOT", "").strip()
    if not root:
        raise ToolError("AUDIT_MCP_ROOT is not set — the bridge has no repo to audit.")
    path = Path(root).expanduser().resolve()
    if not path.is_dir():
        raise ToolError(f"AUDIT_MCP_ROOT does not exist: {path}")
    return path


def _resolve_in_root(relative: str) -> Path:
    """Resolve *relative* inside the repo root, refusing escapes."""
    root = _repo_root()
    candidate = (root / relative).resolve()
    if candidate != root and root not in candidate.parents:
        raise ToolError(f"Refused: {relative!r} resolves outside the audited repo.")
    return candidate


def _run(args: list[str], timeout: int = DEFAULT_TIMEOUT_SECS) -> str:
    """Run a command in the repo root and return combined output."""
    _reject_network_access(args)
    binary = shutil.which(args[0])
    if binary is None:
        raise ToolError(f"{args[0]!r} is not on PATH. Install Foundry (foundryup).")

    try:
        completed = subprocess.run(  # noqa: S603 - argv list, never a shell string
            [binary, *args[1:]],
            cwd=_repo_root(),
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired:
        raise ToolError(f"{args[0]} timed out after {timeout}s.") from None

    output = (completed.stdout or "") + (completed.stderr or "")
    output = output.strip() or f"(no output, exit code {completed.returncode})"
    if len(output) > MAX_OUTPUT_CHARS:
        omitted = len(output) - MAX_OUTPUT_CHARS
        output = output[:MAX_OUTPUT_CHARS] + f"\n... [{omitted} chars truncated]"
    return f"exit_code: {completed.returncode}\n\n{output}"


# --------------------------------------------------------------------------
# Tools
# --------------------------------------------------------------------------


def tool_list_contracts(_args: dict[str, Any]) -> str:
    """List the Solidity source files in the audited repo (excluding deps/tests)."""
    root = _repo_root()
    skip = {
        "lib", "node_modules", "out", "cache", ".git", "test", "tests", "script",
        "scripts", "abi", "artifacts", "deployments", "broadcast", "snapshots",
        "txs", "tasks", "web3-functions", "mocks",
    }
    found: list[str] = []
    for path in sorted(root.rglob("*.sol")):
        rel = path.relative_to(root)
        if any(part in skip for part in rel.parts):
            continue
        found.append(f"{rel}  ({path.stat().st_size} bytes)")
    if not found:
        return "No in-scope .sol sources found under the repo root."
    return "In-scope Solidity sources:\n" + "\n".join(found)


def tool_read_file(args: dict[str, Any]) -> str:
    """Read a source file from the audited repo, by its path relative to the repo root."""
    rel = (args.get("path") or "").strip()
    if not rel:
        raise ToolError("path is required — e.g. src/VulnBank.sol (see list_contracts).")
    target = _resolve_in_root(rel)
    if not target.is_file():
        raise ToolError(f"Not a file: {rel}. Call list_contracts to see what's available.")
    text = target.read_text(encoding="utf-8", errors="replace")
    if len(text) > MAX_OUTPUT_CHARS:
        text = text[:MAX_OUTPUT_CHARS] + f"\n... [truncated, {len(text) - MAX_OUTPUT_CHARS} more chars]"
    return f"// {rel}\n{text}"


def tool_match_historical_exploits(args: dict[str, Any]) -> str:
    """Match a contract (or snippet) against the historical-exploit corpus.

    Calls the backend precedent service (which owns Qdrant + embeddings) and
    returns the most similar known DeFi hacks, each with its root cause and
    attack steps. A match is a LEAD to check, never a finding on its own.
    Soft-fails: if the corpus is unavailable, says so and tells the desk to
    proceed without it rather than erroring the audit.
    """
    code = (args.get("code") or "").strip()
    path = (args.get("path") or "").strip()
    if not code and not path:
        raise ToolError("Pass either `code` (a snippet) or `path` (a repo-relative file).")
    if path and not code:
        target = _resolve_in_root(path)
        if not target.is_file():
            raise ToolError(f"Not a file: {path}. Call list_contracts for valid paths.")
        code = target.read_text(encoding="utf-8", errors="replace")

    payload = {
        "code": code[:60_000],
        "top_k": int(args.get("top_k") or 5),
    }
    if args.get("min_score") is not None:
        payload["min_score"] = float(args["min_score"])

    req = urllib.request.Request(
        PRECEDENT_SERVICE_URL,
        data=json.dumps(payload).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "X-Claim-Secret": PRECEDENT_SERVICE_SECRET,
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=PRECEDENT_TIMEOUT_SECS) as resp:
            body = json.loads(resp.read().decode("utf-8"))
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        return (
            "Precedent corpus unavailable "
            f"({type(exc).__name__}: {getattr(exc, 'reason', exc)}). "
            "Proceed with the audit using code review and proofs; precedent "
            "matching is advisory and not required."
        )
    except (ValueError, json.JSONDecodeError) as exc:
        return f"Precedent service returned an unreadable response ({exc}). Proceed without it."

    matches = body.get("matches") or []
    if not matches:
        return "No historical-exploit precedents matched above the similarity threshold."

    lines = [f"match_count: {len(matches)}"]
    for i, m in enumerate(matches, 1):
        name = m.get("name") or m.get("hack_id") or "Unknown incident"
        score = m.get("score")
        loss = m.get("loss_usd")
        head = f"{i}. {name}"
        if loss:
            head += f" (~${loss:,} lost)" if isinstance(loss, (int, float)) else f" ({loss})"
        if score is not None:
            head += f" [score {score:.2f}]" if isinstance(score, (int, float)) else f" [score {score}]"
        lines.append(head)
        if m.get("one_liner"):
            lines.append(f"   {m['one_liner']}")
        if m.get("root_cause"):
            lines.append(f"   Root cause: {m['root_cause']}")
        steps = m.get("attack_steps")
        if steps:
            if isinstance(steps, list):
                steps = " ".join(f"{n})" + s for n, s in enumerate(steps, 1))
            lines.append(f"   Attack steps: {steps}")
        if m.get("source_url"):
            lines.append(f"   Reference: {m['source_url']}")
    out = "\n".join(lines)
    if len(out) > MAX_OUTPUT_CHARS:
        out = out[:MAX_OUTPUT_CHARS] + "\n... [truncated]"
    return out


def tool_forge_build(_args: dict[str, Any]) -> str:
    """Compile the audited project."""
    return _run(["forge", "build"])


def tool_forge_test(args: dict[str, Any]) -> str:
    """Run the project's Foundry tests, optionally narrowed to one path."""
    argv = ["forge", "test", "-vvv"]
    match_path = (args.get("match_path") or "").strip()
    if match_path:
        argv += ["--match-path", match_path]
    match_test = (args.get("match_test") or "").strip()
    if match_test:
        argv += ["--match-test", match_test]
    return _run(argv)


def tool_create_proof_of_code(args: dict[str, Any]) -> str:
    """Write a Foundry test that proves a finding, then run only that test.

    This is the Verifier's instrument: a finding is Proven only when the test
    written here passes against the customer's own code.
    """
    proof_code = args.get("proof_code") or ""
    if not proof_code.strip():
        raise ToolError("proof_code is required — pass the full Solidity test source.")

    filename = (args.get("filename") or "").strip()
    if not filename:
        filename = f"Proof_{uuid.uuid4().hex[:8]}.sol"
    if not filename.endswith(".sol"):
        filename += ".sol"
    if "/" in filename or "\\" in filename:
        raise ToolError("filename must be a bare file name, not a path.")

    target_dir = _resolve_in_root(str(GENERATED_TESTS_SUBDIR))
    target_dir.mkdir(parents=True, exist_ok=True)
    target = target_dir / filename
    target.write_text(proof_code, encoding="utf-8")

    relative = target.relative_to(_repo_root())
    result = _run(["forge", "test", "-vvv", "--match-path", str(relative)])
    passed = result.startswith("exit_code: 0")

    return (
        f"proof_file: {relative}\n"
        f"test_passed: {str(passed).lower()}\n"
        f"rerun_command: forge test --match-path {relative}\n\n"
        f"{result}"
    )


TOOLS: list[dict[str, Any]] = [
    {
        "name": "list_contracts",
        "description": (
            "List the in-scope Solidity source files in the audited repository. "
            "Call this first to see what contracts exist — the code is reachable only "
            "through these tools, not as files in your workspace."
        ),
        "inputSchema": {"type": "object", "properties": {}},
        "handler": tool_list_contracts,
    },
    {
        "name": "read_file",
        "description": (
            "Read a source file from the audited repository by its path relative to the "
            "repo root (e.g. src/VulnBank.sol). Use list_contracts to find paths. This is "
            "how you inspect the code to find vulnerabilities."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Repo-relative file path, e.g. src/VulnBank.sol"}
            },
            "required": ["path"],
        },
        "handler": tool_read_file,
    },
    {
        "name": "match_historical_exploits",
        "description": (
            "Match an in-scope contract against a corpus of real historical DeFi hacks "
            "and return the most similar ones with their root cause and attack steps. "
            "Call it per in-scope contract to seed leads ('this resembles hack X — check "
            "for <root cause> here'). A match is a lead to verify, not a finding on its own; "
            "confirm with code review and a proof. Advisory — proceeds if the corpus is down."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Repo-relative file to match, e.g. contracts/AppTreasury.sol"},
                "code": {"type": "string", "description": "Alternatively, a raw code snippet to match."},
                "top_k": {"type": "integer", "description": "Max precedents to return (default 5)."},
                "min_score": {"type": "number", "description": "Optional similarity floor (0-1)."},
            },
        },
        "handler": tool_match_historical_exploits,
    },
    {
        "name": "forge_build",
        "description": (
            "Compile the audited project with `forge build`. A project that will not "
            "compile cannot be proven, so run this before attempting a proof."
        ),
        "inputSchema": {"type": "object", "properties": {}},
        "handler": tool_forge_build,
    },
    {
        "name": "forge_test",
        "description": (
            "Run the project's existing Foundry tests on the local in-process EVM. "
            "Narrow with match_path or match_test to keep output small."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "match_path": {
                    "type": "string",
                    "description": "Only run tests in this file, e.g. test/Foo.t.sol",
                },
                "match_test": {
                    "type": "string",
                    "description": "Only run test functions matching this regex.",
                },
            },
        },
        "handler": tool_forge_test,
    },
    {
        "name": "create_proof_of_code_and_test",
        "description": (
            "Write a Foundry test that demonstrates a vulnerability against the "
            "audited code, then run that test alone. Returns test_passed plus the "
            "exact command to re-run it. A finding counts as Proven only when this "
            "reports test_passed: true."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "proof_code": {
                    "type": "string",
                    "description": (
                        "Complete Solidity test source. Name test functions with the "
                        "`test` prefix so Forge discovers them."
                    ),
                },
                "filename": {
                    "type": "string",
                    "description": "Optional bare file name, e.g. ProofReentrancy.sol",
                },
            },
            "required": ["proof_code"],
        },
        "handler": tool_create_proof_of_code,
    },
]

_HANDLERS = {t["name"]: t["handler"] for t in TOOLS}
_TOOL_MANIFEST = [{k: v for k, v in t.items() if k != "handler"} for t in TOOLS]


# --------------------------------------------------------------------------
# JSON-RPC / MCP
# --------------------------------------------------------------------------


def _text_result(text: str, is_error: bool = False) -> dict[str, Any]:
    return {"content": [{"type": "text", "text": text}], "isError": is_error}


def dispatch(method: str, params: dict[str, Any]) -> dict[str, Any]:
    """Map one MCP method to its result payload."""
    if method == "initialize":
        return {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
        }
    if method == "tools/list":
        return {"tools": _TOOL_MANIFEST}
    if method == "tools/call":
        name = params.get("name", "")
        handler = _HANDLERS.get(name)
        if handler is None:
            return _text_result(f"Unknown tool: {name!r}", is_error=True)
        try:
            return _text_result(handler(params.get("arguments") or {}))
        except ToolError as exc:
            return _text_result(str(exc), is_error=True)
        except Exception as exc:  # noqa: BLE001 - a crash here must not kill the desk
            return _text_result(f"{type(exc).__name__}: {exc}", is_error=True)
    # Notifications (e.g. notifications/initialized) carry no id and want no
    # result; an empty object is a reply the client discards.
    return {}


class _Handler(BaseHTTPRequestHandler):
    server_version = f"{SERVER_NAME}/{SERVER_VERSION}"

    def _send(self, status: int, payload: dict[str, Any]) -> None:
        body = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _authenticated(self) -> bool:
        expected = os.environ.get("AUDIT_MCP_BEARER", "")
        if not expected:
            # Refuse to run open. An unauthenticated tool server that can write
            # files and execute binaries is not something to leave listening.
            return False
        return self.headers.get("Authorization", "") == f"Bearer {expected}"

    def do_POST(self) -> None:  # noqa: N802 - name fixed by BaseHTTPRequestHandler
        if not self._authenticated():
            self._send(401, {"error": "missing or wrong bearer"})
            return

        try:
            length = int(self.headers.get("Content-Length") or 0)
            body = json.loads(self.rfile.read(length) or b"{}")
        except (ValueError, json.JSONDecodeError):
            self._send(400, {"error": "malformed JSON body"})
            return

        request_id = body.get("id")
        method = body.get("method", "")
        params = body.get("params") or {}
        result = dispatch(method, params)
        self._send(200, {"jsonrpc": "2.0", "id": request_id, "result": result})

    def log_message(self, fmt: str, *args: Any) -> None:
        # One line per call, on stderr, so a desk run can be followed live.
        print(f"[audit-mcp] {fmt % args}", flush=True)


def main() -> None:
    port = int(os.environ.get("AUDIT_MCP_PORT", "8900"))
    host = os.environ.get("AUDIT_MCP_HOST", "127.0.0.1")

    if not os.environ.get("AUDIT_MCP_BEARER"):
        raise SystemExit(
            "AUDIT_MCP_BEARER is not set. The bridge executes binaries and writes "
            "files; it will not listen without a credential."
        )
    root = os.environ.get("AUDIT_MCP_ROOT", "<unset>")

    print(f"[audit-mcp] endpoint   http://{host}:{port}/mcp", flush=True)
    print(f"[audit-mcp] repo root  {root}", flush=True)
    print(f"[audit-mcp] tools      {', '.join(_HANDLERS)}", flush=True)
    ThreadingHTTPServer((host, port), _Handler).serve_forever()


if __name__ == "__main__":
    main()
