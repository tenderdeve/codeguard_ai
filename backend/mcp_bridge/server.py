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

import fnmatch
import html
import json
import os
import re
import shutil
import subprocess
import threading
import urllib.error
import urllib.request
import uuid
from datetime import UTC
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, NamedTuple

from mcp_bridge import call_trace, function_matrix, precedent_filter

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

# AUDIT_MCP_EXCLUDE="audits/,disclosures/,*.pdf"   repo paths withheld from seats
# AUDIT_PRECEDENT_EXCLUDE="resupply,2025-06-resupplyfi"  precedents withheld (see precedent_filter)
# "dir/" withholds that directory at any depth; other patterns are fnmatch globs
# tested against the repo-relative path and the bare file name.


def _csv_env(name: str) -> list[str]:
    return [item.strip() for item in os.environ.get(name, "").split(",") if item.strip()]


def _is_excluded(relative: str) -> bool:
    """True when the repo-relative path is withheld by ``AUDIT_MCP_EXCLUDE``."""
    rel = relative.replace("\\", "/").removeprefix("./")
    parts = rel.split("/")
    name = parts[-1]
    for pattern in _csv_env("AUDIT_MCP_EXCLUDE"):
        if pattern.endswith("/"):
            directory = pattern.strip("/")
            dir_parts = directory.split("/")
            span = len(dir_parts)
            if any(parts[i : i + span] == dir_parts for i in range(len(parts) - span)):
                return True
        elif fnmatch.fnmatch(rel, pattern) or fnmatch.fnmatch(name, pattern):
            return True
    return False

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


def _resolve_readable(relative: str) -> Path:
    """Resolve a seat-supplied path for reading: inside the root and not withheld."""
    target = _resolve_in_root(relative)
    rel = target.relative_to(_repo_root()).as_posix() if target != _repo_root() else ""
    if rel and _is_excluded(rel):
        raise ToolError(
            f"Refused: {relative!r} is withheld from this audit. Work from the source "
            "code (list_contracts) instead."
        )
    return target


def _withheld_present(root: Path) -> str | None:
    if not _csv_env("AUDIT_MCP_EXCLUDE"):
        return None
    for path in root.rglob("*"):
        rel = path.relative_to(root).as_posix()
        if rel.split("/", 1)[0] in {"audit-report", "out", "cache"}:
            continue
        if _is_excluded(rel if path.is_file() else f"{rel}/x"):
            return rel
    return None


def _forge_sandbox_violation(root: Path) -> str | None:
    """Reason the effective forge config lets a proof escape the repo, or None."""
    try:
        raw = subprocess.run(  # noqa: S603
            [shutil.which("forge") or "forge", "config", "--json"],
            cwd=root,
            env=_forge_env(),
            capture_output=True,
            text=True,
            timeout=60,
        ).stdout
        config = json.loads(raw)
    except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError):
        return "the effective forge config could not be read"
    if config.get("ffi"):
        return "foundry.toml enables ffi (vm.ffi runs shell commands)"
    for perm in config.get("fs_permissions") or []:
        path = (root / str(perm.get("path", ""))).resolve()
        if path != root.resolve() and root.resolve() not in path.parents:
            return f"fs_permissions grants access outside the repo: {perm.get('path')!r}"
    return None


_FORGE_ENV_KEEP = ("PATH", "HOME", "TMPDIR", "LANG", "LC_ALL", "SVM_HOME")
_NO_NETWORK_PROFILE = "(version 1)(allow default)(deny network-outbound (remote ip))"


def _forge_env() -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if k in _FORGE_ENV_KEEP}
    env.update({k: v for k, v in os.environ.items() if k.startswith("FOUNDRY_")})
    return env


def _offline(argv: list[str]) -> list[str]:
    sandbox = shutil.which("sandbox-exec")
    return [sandbox, "-p", _NO_NETWORK_PROFILE, *argv] if sandbox else argv


def _run(args: list[str], timeout: int = DEFAULT_TIMEOUT_SECS) -> str:
    """Run a command in the repo root and return combined output."""
    _reject_network_access(args)
    if args[0] == "forge":
        present = _withheld_present(_repo_root())
        if present:
            raise ToolError(
                f"Refused to run forge: withheld path {present!r} is inside the repo, and a "
                "proof could read it. Remove withheld files from the repo before proving."
            )
    if args[0] == "forge" and args[1:2] != ["config"]:
        why = _forge_sandbox_violation(_repo_root())
        if why:
            raise ToolError(
                f"Refused to run forge: {why}. Proofs run without ffi and with file "
                "access limited to the repo; set ffi = false and keep fs_permissions "
                "inside the repo."
            )
    binary = shutil.which(args[0])
    if binary is None:
        raise ToolError(f"{args[0]!r} is not on PATH. Install Foundry (foundryup).")

    argv = [binary, *args[1:]]
    env = None
    if args[0] == "forge":
        env = _forge_env()
        if args[1:2] == ["test"]:
            argv = _offline(argv)
    try:
        completed = subprocess.run(  # noqa: S603 - argv list, never a shell string
            argv,
            cwd=_repo_root(),
            capture_output=True,
            text=True,
            timeout=timeout,
            env=env,
        )
    except subprocess.TimeoutExpired:
        raise ToolError(f"{args[0]} timed out after {timeout}s.") from None

    output = (completed.stdout or "") + (completed.stderr or "")
    output = output.strip() or f"(no output, exit code {completed.returncode})"
    if len(output) > MAX_OUTPUT_CHARS:
        omitted = len(output) - MAX_OUTPUT_CHARS
        half = MAX_OUTPUT_CHARS // 2
        output = (
            output[:half]
            + f"\n... [{omitted} chars truncated] ...\n"
            + output[-half:]
        )
    return f"exit_code: {completed.returncode}\n\n{output}"


# --------------------------------------------------------------------------
# Tools
# --------------------------------------------------------------------------


_NOT_SOURCE_DIRS = {
    "lib", "node_modules", "out", "cache", ".git", "test", "tests", "script",
    "scripts", "abi", "artifacts", "deployments", "broadcast", "snapshots",
    "txs", "tasks", "web3-functions", "mocks", "gitmodules",
}


def tool_list_contracts(args: dict[str, Any]) -> str:
    """List the Solidity source files in the audited repo (excluding deps/tests)."""
    root = _repo_root()
    skip = _NOT_SOURCE_DIRS
    under = (args.get("under") or "").strip().strip("/")
    if under and _is_excluded(f"{under}/x.sol"):
        raise ToolError(f"Refused: '{under}' is withheld from this audit.")
    base = _resolve_readable(under) if under else root
    if not base.is_dir():
        raise ToolError(f"Not a directory: {under}. Call list_contracts with no arguments.")
    found: list[str] = []
    for path in sorted(base.rglob("*.sol")):
        rel = path.relative_to(root)
        parts = rel.relative_to(under).parts if under else rel.parts
        if any(part in skip for part in parts) or _is_excluded(rel.as_posix()):
            continue
        found.append(f"{rel}  ({path.stat().st_size} bytes)")
    if not found:
        return "No in-scope .sol sources found under " + (under or "the repo root") + "."
    listing = "In-scope Solidity sources:\n" + "\n".join(found)
    if len(listing) <= MAX_OUTPUT_CHARS:
        return listing
    counts: dict[str, int] = {}
    for line in found:
        parts = Path(line.split("  (")[0]).parts
        key = "/".join(parts[: len(Path(under).parts) + 2 if under else 2][:-1]) or "."
        counts[key] = counts.get(key, 0) + 1
    rows = "\n".join(f"{d}/  ({n} files)" for d, n in sorted(counts.items()))
    return (
        f"{len(found)} Solidity sources — too many for one listing. Directories:\n{rows}\n"
        "Call list_contracts with under=<directory> to list one of them."
    )


def source_lines(text: str) -> list[str]:
    """Lines as the harness counts them: split on newline, trailing CR dropped."""
    lines = text.split("\n")
    if lines[-1] == "":
        lines.pop()
    return [line.removesuffix("\r") for line in lines]


def tool_read_file(args: dict[str, Any]) -> str:
    """Read a source file from the audited repo, each line prefixed by its number."""
    asked = (args.get("path") or "").strip()
    if not asked:
        raise ToolError("path is required — e.g. src/VulnBank.sol (see list_contracts).")
    target = _resolve_readable(asked)
    if not target.is_file():
        raise ToolError(f"Not a file: {asked}. Call list_contracts to see what's available.")
    rel = target.relative_to(_repo_root()).as_posix()
    lines = source_lines(target.read_bytes().decode("utf-8", errors="replace"))
    total = len(lines)
    if not total:
        return f"// {rel} (empty file)"
    start = max(int(args.get("start_line") or 1), 1)
    if start > total:
        raise ToolError(f"{rel} has {total} lines; start_line {start} is past the end.")
    last = min(int(args.get("end_line") or total), total)
    if last < start:
        raise ToolError(f"end_line {last} is before start_line {start}.")
    width = len(str(total))
    page: list[str] = []
    size = 0
    for number in range(start, last + 1):
        row = f"{number:>{width}}| {lines[number - 1]}\n"
        if page and size + len(row) > MAX_OUTPUT_CHARS:
            break
        page.append(row)
        size += len(row)
    end = start + len(page) - 1
    header = f"// {rel} (lines {start}-{end} of {total})"
    more = f" end_line={last}" if last < total else ""
    footer = (
        f"... [lines {end + 1}-{last} not shown: call read_file with "
        f"path={rel!r} start_line={end + 1}{more}]"
        if end < last
        else ""
    )
    return f"{header}\n{''.join(page)}{footer}"


_ANCHOR_HELP = (
    "match_historical_exploits needs `anchor`: the code site you read and suspect, as "
    "Contract.function (e.g. Vault.withdraw) or path:function (e.g. src/Vault.sol:withdraw). "
    "Precedents are leads for a specific function, not a lookup by protocol name."
)
_SPECIAL_FUNCTIONS = {"constructor", "fallback", "receive"}


def _defines_function(text: str, function: str) -> bool:
    prefix = "" if function in _SPECIAL_FUNCTIONS else r"\bfunction\s+"
    return re.search(rf"{prefix}\b{re.escape(function)}\s*\(", text) is not None


def _anchor_sources(container: str) -> list[str]:
    if container.endswith(".sol"):
        target = _resolve_readable(container)
        rel = target.relative_to(_repo_root()).as_posix()
        return [text for path, text in _solidity_sources() if path == rel]
    declares = re.compile(rf"\b(?:contract|library|interface)\s+{re.escape(container)}\b")
    return [text for _path, text in _solidity_sources() if declares.search(text)]


def _check_anchor(anchor: str) -> None:
    """Refuse a precedent lookup that does not name a function in the audited code."""
    container, _, function = anchor.rpartition(":" if ":" in anchor else ".")
    container, function = container.strip(), function.strip()
    if not container or not re.fullmatch(r"[A-Za-z_]\w*", function):
        raise ToolError(_ANCHOR_HELP)
    if not any(_defines_function(text, function) for text in _anchor_sources(container)):
        raise ToolError(
            f"Anchor {anchor!r} is not a function in the audited sources. Read the code "
            "first (list_contracts, read_file) and anchor the lookup on a function you read."
        )


def _drop_withheld(matches: list[dict[str, Any]], withheld: list[str]) -> list[dict[str, Any]]:
    kept, dropped = [], {"metadata": 0, "text": 0}
    for match in matches:
        reason = precedent_filter.withheld_by(match, withheld)
        if reason:
            dropped[reason] += 1
        else:
            kept.append(match)
    if withheld:
        returned = ", ".join(str(m.get("hack_id") or m.get("external_id") or "?") for m in kept)
        print(
            f"[audit-mcp] precedents withheld {sum(dropped.values())} "
            f"(metadata {dropped['metadata']}, text {dropped['text']}); "
            f"returned: {returned or 'none'}",
            flush=True,
        )
    return kept


def tool_match_historical_exploits(args: dict[str, Any]) -> str:
    """Match a contract (or snippet) against the historical-exploit corpus.

    Calls the backend precedent service (which owns Qdrant + embeddings) and
    returns the most similar known DeFi hacks, each with its root cause and
    attack steps. A match is a LEAD to check, never a finding on its own.
    Soft-fails: if the corpus is unavailable, says so and tells the desk to
    proceed without it rather than erroring the audit.
    """
    _check_anchor((args.get("anchor") or "").strip())
    hypothesis = (args.get("hypothesis") or "").strip()
    code = (args.get("code") or "").strip()
    path = (args.get("path") or "").strip()
    if not hypothesis and not code and not path:
        raise ToolError(
            "Pass `hypothesis` (a plain-language bug description — preferred, matches "
            "on vulnerability class), or `code`/`path` (a snippet or repo-relative file)."
        )
    if path and not code:
        target = _resolve_readable(path)
        if not target.is_file():
            raise ToolError(f"Not a file: {path}. Call list_contracts for valid paths.")
        code = target.read_text(encoding="utf-8", errors="replace")

    payload = {
        "hypothesis": hypothesis or None,
        "code": code[:60_000],
        "top_k": int(args.get("top_k") or 5),
    }
    if args.get("min_score") is not None:
        payload["min_score"] = float(args["min_score"])
    withheld = sorted(set(_csv_env("AUDIT_PRECEDENT_EXCLUDE")))
    if withheld:
        payload["exclude_external_ids"] = withheld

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

    matches = _drop_withheld(body.get("matches") or [], withheld)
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


def _evaluate_forge_output(result: str) -> tuple[bool, bool]:
    """Judge a `forge test` run. Returns (passed, tests_executed).

    Shared by the proof tool and verify_finding so BOTH decide "passed"
    identically. A clean exit is NOT proof: `forge test` exits 0 even when it
    compiles nothing and runs ZERO tests (wrong test/src path, missing deps, an
    uninitialised forge-std submodule). Require a zero exit AND evidence at least
    one test actually ran and passed. A zero-test summary is inconclusive.
    """
    exit_ok = result.startswith("exit_code: 0")
    ran_match = re.search(r"(\d+)\s+passed", result)
    tests_executed = bool(ran_match) and int(ran_match.group(1)) >= 1
    no_tests = (
        "Nothing to compile" in result
        or "No tests to run" in result
        or re.search(r"\b0 tests\b", result) is not None
        or (re.search(r"\b0 passed\b", result) is not None)
    )
    passed = exit_ok and tests_executed and not no_tests
    return passed, tests_executed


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

    passed, ran = _evaluate_forge_output(result)
    exit_ok = result.startswith("exit_code: 0")

    if exit_ok and not passed:
        status_note = (
            "\n\nWARNING: forge exited 0 but NO test executed (0 tests compiled/run). "
            "This is NOT a pass — the proof is inconclusive. Likely the repo's "
            "foundry test path/src differs from this file's location, deps/submodules "
            "are missing, or nothing compiled. Do not rank the finding on this result."
        )
    else:
        status_note = ""

    return (
        f"proof_file: {relative}\n"
        f"test_passed: {str(passed).lower()}\n"
        f"tests_executed: {str(ran).lower()}\n"
        f"rerun_command: forge test --match-path {relative}{status_note}\n\n"
        f"{result}"
    )


_CHROME_CANDIDATES = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "google-chrome",
    "chromium",
    "chromium-browser",
]


def _find_chrome() -> str | None:
    """Locate a headless-capable Chrome/Chromium for PDF rendering."""
    for cand in _CHROME_CANDIDATES:
        if cand.startswith("/") and os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
        found = shutil.which(cand)
        if found:
            return found
    return None


def _markdown_to_html(md: str) -> str:
    """Render a Markdown subset (headings, bold, code, lists, hr, tables) to HTML.

    Stdlib-only, deliberately small. Everything is HTML-escaped first, so the
    customer's finding text can never inject markup into the report.
    """
    lines = md.replace("\r\n", "\n").split("\n")
    out: list[str] = []
    in_code = False
    in_list = False
    in_table = False

    def close_list() -> None:
        nonlocal in_list
        if in_list:
            out.append("</ul>")
            in_list = False

    def close_table() -> None:
        nonlocal in_table
        if in_table:
            out.append("</tbody></table></div>")
            in_table = False

    def inline(t: str) -> str:
        t = html.escape(t)
        t = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", t)
        t = re.sub(r"`([^`]+?)`", r"<code>\1</code>", t)
        return t

    for raw in lines:
        if raw.strip().startswith("```"):
            if in_code:
                out.append("</code></pre>")
                in_code = False
            else:
                close_list()
                close_table()
                out.append('<pre><code>')
                in_code = True
            continue
        if in_code:
            out.append(html.escape(raw))
            continue

        stripped = raw.strip()
        # table row: | a | b |
        if stripped.startswith("|") and stripped.endswith("|") and stripped.count("|") >= 2:
            cells = [c.strip() for c in stripped.strip("|").split("|")]
            if set("".join(cells)) <= set("-: "):  # separator row
                continue
            if not in_table:
                close_list()
                out.append('<div class="tbl"><table><tbody>')
                in_table = True
            out.append("<tr>" + "".join(f"<td>{inline(c)}</td>" for c in cells) + "</tr>")
            continue
        close_table()

        if not stripped:
            close_list()
            continue
        if stripped in ("---", "***", "___"):
            close_list()
            out.append("<hr>")
            continue
        m = re.match(r"^(#{1,4})\s+(.*)$", stripped)
        if m:
            close_list()
            lvl = len(m.group(1))
            out.append(f"<h{lvl}>{inline(m.group(2))}</h{lvl}>")
            continue
        m = re.match(r"^[-*+]\s+(.*)$", stripped)
        if m:
            if not in_list:
                out.append("<ul>")
                in_list = True
            out.append(f"<li>{inline(m.group(1))}</li>")
            continue
        close_list()
        out.append(f"<p>{inline(stripped)}</p>")

    if in_code:
        out.append("</code></pre>")
    close_list()
    close_table()
    return "\n".join(out)


_REPORT_CSS = """
@page { size: A4; margin: 20mm 16mm 18mm; }
* { box-sizing: border-box; }
body { font-family: -apple-system, 'Helvetica Neue', Arial, sans-serif; color: #141922;
  font-size: 10.5pt; line-height: 1.5; margin: 0; }
.cg-head { border-bottom: 3px solid #0f9d7a; padding-bottom: 10px; margin-bottom: 18px;
  display: flex; justify-content: space-between; align-items: flex-end; }
.cg-head .brand { font-weight: 800; font-size: 17pt; letter-spacing: -.02em; }
.cg-head .brand span { color: #0f9d7a; }
.cg-head .meta { font-size: 8.5pt; color: #5b6472; text-align: right; font-family: ui-monospace, Menlo, monospace; }
h1 { font-size: 15pt; margin: 18px 0 6px; letter-spacing: -.02em; }
h2 { font-size: 13pt; margin: 20px 0 6px; padding-top: 6px; border-top: 1px solid #e3e7ee; letter-spacing: -.01em; }
h3 { font-size: 11pt; margin: 14px 0 4px; }
h4 { font-size: 10pt; margin: 10px 0 3px; color: #0b7a5f; }
p { margin: 5px 0; }
ul { margin: 5px 0 5px 0; padding-left: 20px; }
li { margin: 2px 0; }
code { font-family: ui-monospace, 'SF Mono', Menlo, monospace; font-size: 9pt;
  background: #f1f5f4; padding: 1px 4px; border-radius: 3px; }
pre { background: #0f1620; color: #d7e0ea; border-radius: 6px; padding: 10px 12px;
  overflow-x: auto; font-size: 8.5pt; line-height: 1.45; white-space: pre-wrap; word-break: break-word; }
pre code { background: none; color: inherit; padding: 0; font-size: 8.5pt; }
hr { border: none; border-top: 1px solid #e3e7ee; margin: 14px 0; }
.tbl { overflow-x: auto; margin: 8px 0; }
table { width: 100%; border-collapse: collapse; font-size: 9pt; }
td { border: 1px solid #e3e7ee; padding: 5px 8px; vertical-align: top; }
tr:first-child td { background: #f8fafc; font-weight: 600; }
.cg-foot { margin-top: 22px; padding-top: 8px; border-top: 1px solid #e3e7ee;
  font-size: 7.5pt; color: #8a93a6; font-family: ui-monospace, monospace;
  display: flex; justify-content: space-between; }
"""


def tool_generate_report(args: dict[str, Any]) -> str:
    """Render the desk's findings into a branded PDF audit report.

    This is the desk's own report writer: it takes the final findings (Markdown)
    and produces a CodeGuard-branded PDF in the customer repo, rendered with a
    local headless Chrome. No network, no external service.
    """
    body_md = args.get("report_markdown") or args.get("markdown") or ""
    if not body_md.strip():
        raise ToolError("report_markdown is required — pass the full findings report in Markdown.")
    title = (args.get("title") or "Smart-Contract Security Audit").strip()
    subtitle = (args.get("subtitle") or "").strip()

    filename = (args.get("filename") or "audit-report.pdf").strip()
    if not filename.endswith(".pdf"):
        filename += ".pdf"
    if "/" in filename or "\\" in filename:
        raise ToolError("filename must be a bare file name, not a path.")

    chrome = _find_chrome()
    if chrome is None:
        raise ToolError("No headless Chrome/Chromium found to render the PDF.")

    from datetime import datetime

    stamp = datetime.now(UTC).strftime("%Y-%m-%d %H:%M UTC")
    body_html = _markdown_to_html(body_md)
    sub_html = f'<h1>{html.escape(title)}</h1>' + (f'<p style="color:#5b6472;margin-top:-2px">{html.escape(subtitle)}</p>' if subtitle else "")
    page = (
        "<!doctype html><html><head><meta charset='utf-8'>"
        f"<style>{_REPORT_CSS}</style></head><body>"
        "<div class='cg-head'><div class='brand'>Code<span>Guard</span></div>"
        f"<div class='meta'>AI Audit Desk<br>{html.escape(stamp)}</div></div>"
        f"{sub_html}{body_html}"
        "<div class='cg-foot'><span>CodeGuard AI Audit Desk</span>"
        "<span>Every critical finding is backed by a re-runnable proof.</span></div>"
        "</body></html>"
    )

    out_dir = _resolve_in_root("audit-report")
    out_dir.mkdir(parents=True, exist_ok=True)
    html_path = out_dir / (filename[:-4] + ".html")
    pdf_path = out_dir / filename
    html_path.write_text(page, encoding="utf-8")

    try:
        subprocess.run(  # noqa: S603 - argv list, never a shell string
            [
                chrome, "--headless", "--disable-gpu", "--no-sandbox",
                "--no-pdf-header-footer", f"--print-to-pdf={pdf_path}",
                html_path.as_uri(),
            ],
            capture_output=True, timeout=120, check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise ToolError("Chrome timed out rendering the PDF.") from exc

    if not pdf_path.exists() or pdf_path.stat().st_size == 0:
        raise ToolError("PDF was not produced (Chrome rendered nothing).")

    relative = pdf_path.relative_to(_repo_root())
    size_kb = pdf_path.stat().st_size // 1024
    return (
        f"report_pdf: {relative}\n"
        f"absolute_path: {pdf_path}\n"
        f"size_kb: {size_kb}\n"
        f"open_command: open \"{pdf_path}\"\n"
        "The audit report PDF has been generated in the customer repo."
    )


_VERIFY_SYSTEM = (
    "You are an adversarial second auditor. You are handed ONE finding another "
    "auditor claims to have proven, plus its Foundry proof-of-concept, plus a "
    "PROOF_STATUS line telling you whether the bridge itself just re-ran that "
    "proof and saw it pass.\n\n"
    "PROOF PRECEDENCE — read carefully. A proof the bridge re-ran and saw PASS "
    "is the strongest evidence in this system. When PROOF_STATUS says the proof "
    "passed, you may NOT downgrade the finding by arguing around it (e.g. 'the "
    "harm isn't real', 'that's intended behaviour', 'an attacker wouldn't bother'). "
    "You may downgrade a PASSING proof ONLY by invalidating the proof itself — "
    "showing the test does not demonstrate what it claims. A plausible-sounding "
    "counter-argument that leaves the passing test standing is NOT grounds to "
    "refute; the proof wins.\n\n"
    "To attack a passing proof you MUST fill proof_attack with a concrete defect:\n"
    "  TAUTOLOGICAL_ASSERTION  — the assert is trivially true / doesn't test the claim\n"
    "  UNREALISTIC_SETUP       — setup forces a state the real contract can't reach\n"
    "  HARM_NOT_DEMONSTRATED   — the test passes but shows no loss/harm/invariant break\n"
    "  MOCK_OR_CHEATCODE_ARTIFACT — the result comes from a mock/vm cheatcode, not the real code\n"
    "  NONE                    — you could not find a concrete defect in the proof\n"
    "and cited_evidence MUST quote the exact proof line/assert you attack. "
    "defect_class=NONE (or no quoted line) means the proof stands — then CONFIRM.\n\n"
    "When PROOF_STATUS says the proof did NOT pass (or there is no proof), review "
    "normally and your verdict governs — call out tautologies, harness artifacts, "
    "fork/pre-condition issues, and whether the claimed severity holds.\n\n"
    "Respond with STRICT JSON only: "
    '{"verdict": "CONFIRMED" | "WEAK" | "REFUTED", "severity_opinion": '
    '"critical"|"high"|"medium"|"low"|"info", "reasoning": "<2-4 sentences>", '
    '"proof_attack": {"defect_class": "TAUTOLOGICAL_ASSERTION"|"UNREALISTIC_SETUP"'
    '|"HARM_NOT_DEMONSTRATED"|"MOCK_OR_CHEATCODE_ARTIFACT"|"NONE", '
    '"cited_evidence": "<exact quoted proof line, or empty>"}, '
    '"weaknesses": ["<each concrete hole, or empty>"]}'
)


def _run_claude_verify(prompt: str, timeout: int = 300) -> str:
    """Run one headless Claude Code pass (fresh context) for adversarial review.

    Uses the `claude` CLI in print mode — it runs on the operator's Claude
    plan, so there is no API key here and no per-token cost. A fresh process
    means the reviewer shares no context with the auditor that produced the
    finding: genuinely independent.
    """
    binary = shutil.which("claude")
    if binary is None:
        raise ToolError("`claude` CLI not on PATH — cannot run independent review.")
    model = os.environ.get("VERIFY_MODEL", "opus")
    try:
        completed = subprocess.run(  # noqa: S603 - argv list, never a shell string
            [binary, "-p", prompt, "--model", model, "--output-format", "json"],
            capture_output=True, text=True, timeout=timeout,
        )
    except subprocess.TimeoutExpired as exc:
        raise ToolError(f"Independent review timed out after {timeout}s.") from exc
    raw = (completed.stdout or "").strip()
    if not raw:
        return (completed.stderr or "(no output from reviewer)").strip()
    # `claude -p --output-format json` wraps the reply; pull the result text out.
    try:
        obj = json.loads(raw)
        return obj.get("result") or obj.get("text") or raw
    except json.JSONDecodeError:
        return raw


def tool_verify_finding(args: dict[str, Any]) -> str:
    """Adversarially review one proven finding with a fresh, independent Claude pass.

    This closes the "single auditor, no review" gap: the lead proves a finding,
    then calls this to have a second auditor — fresh context, same model — try to
    break it. The proof file is read from the repo and shown to the reviewer in
    full. Returns the reviewer's structured verdict (CONFIRMED / WEAK / REFUTED).
    """
    title = (args.get("finding_title") or "").strip()
    desc = (args.get("finding_description") or "").strip()
    if not title or not desc:
        raise ToolError("finding_title and finding_description are required.")
    severity = (args.get("severity") or "unspecified").strip()

    # Ground truth: the bridge RE-RUNS the proof itself, so the proof-vs-review
    # decision rests on an independently-observed pass, not on the caller's or
    # the reviewer's word. A caller-supplied `proof_passed` is only a fallback
    # when there is no proof_file to re-run.
    proof_text = ""
    proof_passed = False
    proof_source = "none"
    proof_rel = (args.get("proof_file") or "").strip()
    if proof_rel:
        target = _resolve_in_root(proof_rel)
        if target.exists():
            proof_text = target.read_text(encoding="utf-8", errors="replace")[:18000]
            run_out = _run(["forge", "test", "-vvv", "--match-path", proof_rel])
            proof_passed, _ran = _evaluate_forge_output(run_out)
            proof_source = "bridge_reran"
        else:
            proof_text = f"(proof_file {proof_rel} not found in repo)"
    if proof_source == "none" and "proof_passed" in args:
        proof_passed = bool(args.get("proof_passed"))
        proof_source = "caller_asserted"

    proof_status = (
        f"PROOF_STATUS: proof_passed={str(proof_passed).lower()} (source={proof_source}). "
        + (
            "The bridge re-ran this proof and it PASSED — treat it as the strongest "
            "evidence; downgrade ONLY via a concrete proof_attack."
            if proof_passed and proof_source == "bridge_reran"
            else "No independently-passing proof — your verdict governs normally."
        )
    )

    prompt = (
        f"{_VERIFY_SYSTEM}\n\n"
        f"{proof_status}\n\n"
        f"CLAIMED FINDING\nTitle: {title}\nClaimed severity: {severity}\n\n"
        f"Description / root cause:\n{desc[:8000]}\n\n"
        f"FOUNDRY PROOF-OF-CONCEPT:\n```solidity\n{proof_text}\n```\n\n"
        "Return the JSON verdict now, nothing else."
    )
    verdict_raw = _run_claude_verify(prompt)
    disposition, note = _adjudicate(verdict_raw, proof_passed, proof_source, severity)
    return (
        f"independent_review_of: {title}\n"
        f"reviewer_model: {os.environ.get('VERIFY_MODEL', 'opus')} (fresh context)\n"
        f"proof_passed: {str(proof_passed).lower()} (source={proof_source})\n"
        f"final_disposition: {disposition}\n"
        f"adjudication: {note}\n\n"
        f"{verdict_raw}"
    )


_VALID_DEFECTS = {
    "TAUTOLOGICAL_ASSERTION",
    "UNREALISTIC_SETUP",
    "HARM_NOT_DEMONSTRATED",
    "MOCK_OR_CHEATCODE_ARTIFACT",
}


def _adjudicate(
    verdict_raw: str, proof_passed: bool, proof_source: str, severity: str
) -> tuple[str, str]:
    """Deterministic precedence: proof > rebuttal. Returns (disposition, note).

    PROVEN_SEVERITY_HELD  — proof passed and the review did not land a concrete,
                            cited proof_attack. Severity floor = claimed; a review
                            may only RAISE it. Never silently dropped.
    CONTESTED_NEEDS_HUMAN — proof passed but the review downgraded WITH a valid
                            cited proof_attack. Goes to the operator, not auto-ship,
                            not auto-drop.
    REVIEW_GOVERNS        — no independently-passing proof; the reviewer's verdict
                            stands (preserves its value on unproven findings and
                            lets it correct false negatives).
    """
    # Only a bridge-observed pass earns precedence; a caller-asserted pass does not.
    if not (proof_passed and proof_source == "bridge_reran"):
        return (
            "REVIEW_GOVERNS",
            "no bridge-verified passing proof — reviewer verdict stands.",
        )

    try:
        data = json.loads(verdict_raw)
    except (json.JSONDecodeError, TypeError):
        # Fail-safe: proof passed, verdict unparseable → proof stands.
        return (
            "PROVEN_SEVERITY_HELD",
            "proof passed; verdict unparseable → proof treated as un-attacked.",
        )

    verdict = str(data.get("verdict", "")).upper()
    attack = data.get("proof_attack") or {}
    defect = str(attack.get("defect_class", "NONE")).upper()
    cited = str(attack.get("cited_evidence", "")).strip()
    valid_attack = defect in _VALID_DEFECTS and bool(cited)

    if verdict in ("REFUTED", "WEAK") and valid_attack:
        return (
            "CONTESTED_NEEDS_HUMAN",
            f"proof passed but review landed a cited {defect} — route to operator.",
        )
    # CONFIRMED, or a downgrade with no valid proof_attack → proof stands.
    reason = (
        "review confirmed the proof."
        if verdict == "CONFIRMED"
        else f"review downgraded ({verdict or 'unknown'}) but filed no valid proof_attack → proof stands."
    )
    return ("PROVEN_SEVERITY_HELD", f"severity_floor={severity}; {reason}")


CHECKLIST_PATH = Path(
    os.environ.get("AUDIT_CHECKLIST") or Path(__file__).with_name("audit_checklist.md")
)


def audit_checklist_text() -> str:
    return CHECKLIST_PATH.read_text(encoding="utf-8")


_SOURCES: dict[str, list[tuple[str, str]]] = {}


def _solidity_sources() -> list[tuple[str, str]]:
    root = _repo_root()
    key = f"{root}|{os.environ.get('AUDIT_MCP_EXCLUDE', '')}"
    if key not in _SOURCES:
        found = []
        for path in sorted(root.rglob("*.sol")):
            rel = path.relative_to(root).as_posix()
            parts = set(rel.split("/"))
            if not path.is_file() or parts & {"out", "cache", ".git", "node_modules", "artifacts"} or _is_excluded(rel):
                continue
            found.append((rel, path.read_bytes().decode("utf-8", errors="replace")))
        _SOURCES[key] = found
    return _SOURCES[key]


def tool_trace_calls(args: dict[str, Any]) -> str:
    """Ordered calls and state writes of one function, internal callees expanded."""
    rel = (args.get("path") or "").strip()
    name = (args.get("function") or "").strip()
    if not rel or not name:
        raise ToolError("path and function are required, e.g. src/Vault.sol and deposit.")
    target = _resolve_readable(rel)
    if not target.is_file():
        raise ToolError(f"Not a file: {rel}. Call list_contracts to see what's available.")
    depth = args.get("depth")
    depth = min(max(int(2 if depth is None else depth), 0), 3)
    rel = target.relative_to(_repo_root()).as_posix()
    try:
        out = call_trace.trace(_solidity_sources, rel, name, depth, MAX_OUTPUT_CHARS)
    except LookupError as exc:
        raise ToolError(str(exc)) from exc
    with _VISITED_LOCK:
        _VISITED.add((rel, name))
    return out


def _in_scope(rel: str) -> bool:
    """Whether `rel` is an audited source under ``AUDIT_MCP_SCOPE`` (dirs or files,
    comma-separated; a leading ``!`` excludes; unset means the whole repo)."""
    if set(rel.split("/")[:-1]) & _NOT_SOURCE_DIRS:
        return False
    scope = _csv_env("AUDIT_MCP_SCOPE")

    def under(entry: str) -> bool:
        entry = entry.strip("/")
        return rel == entry or rel.startswith(entry + "/")

    include = [e for e in scope if not e.startswith("!")]
    excluded = any(under(e[1:]) for e in scope if e.startswith("!"))
    return not excluded and (not include or any(under(e) for e in include))


class Entry(NamedTuple):
    label: str
    name: str
    rel: str
    line: int
    declared_in: str
    features: list[str]


_INVENTORY: dict[str, list[Entry]] = {}
_VISITED: set[tuple[str, str]] = set()
_VISITED_LOCK = threading.Lock()


def _inventory() -> list[Entry]:
    """Every external/public state-changing function of the contracts in scope."""
    key = f"{_repo_root()}|{os.environ.get('AUDIT_MCP_EXCLUDE', '')}|{os.environ.get('AUDIT_MCP_SCOPE', '')}"
    if key not in _INVENTORY:
        found, seen = [], set()
        for rel, _text in _solidity_sources():
            if not _in_scope(rel):
                continue
            try:
                contracts = function_matrix.rows(_solidity_sources, rel)
            except LookupError:
                continue
            for contract, rows in contracts.items():
                for row in rows:
                    fn = row.fn
                    owner = fn.contract if _in_scope(fn.rel) else contract
                    label = f"{owner}.{function_matrix.label(fn)}"
                    if (label, fn.rel, fn.line) not in seen:
                        seen.add((label, fn.rel, fn.line))
                        found.append(Entry(label, fn.name, fn.rel, fn.line, rel,
                                           function_matrix.features(row)))
        _INVENTORY[key] = found
    return _INVENTORY[key]


def tool_list_functions(_args: dict[str, Any]) -> str:
    """Every in-scope external/public state-changing function, one line each."""
    rows = _inventory()
    lines = [f"- {e.label} {e.rel}:{e.line} [{','.join(e.features)}]" for e in rows]
    head = (
        f"{len(rows)} in-scope external/public state-changing functions "
        "(Contract.function(types) file:line [features]):"
    )
    return "\n".join([head, *lines])


def tool_coverage_gaps(_args: dict[str, Any]) -> str:
    """In-scope functions no trace_calls has traced yet."""
    rows = _inventory()
    with _VISITED_LOCK:
        visited = set(_VISITED)
    gaps = [
        f"- {e.label} {e.rel}:{e.line}"
        for e in rows
        if not {(e.rel, e.name), (e.declared_in, e.name)} & visited
    ]
    head = f"traced {len(rows) - len(gaps)} of {len(rows)} in-scope functions"
    return "\n".join([head + (f"; {len(gaps)} not yet traced:" if gaps else "; none left."), *gaps])


def tool_function_matrix(args: dict[str, Any]) -> str:
    """Side-by-side guards, state writes and calls of every state-changing function."""
    rel = (args.get("path") or "").strip()
    if not rel:
        raise ToolError("path is required, e.g. src/Vault.sol.")
    target = _resolve_readable(rel)
    if not target.is_file():
        raise ToolError(f"Not a file: {rel}. Call list_contracts to see what's available.")
    rel = target.relative_to(_repo_root()).as_posix()
    try:
        return function_matrix.matrix(_solidity_sources, rel, MAX_OUTPUT_CHARS)
    except LookupError as exc:
        raise ToolError(str(exc)) from exc


def tool_audit_checklist(_args: dict[str, Any]) -> str:
    """Return the vulnerability-class checklist and proof policy for this audit."""
    return audit_checklist_text()


TOOLS: list[dict[str, Any]] = [
    {
        "name": "audit_checklist",
        "description": (
            "The vulnerability classes to check every in-scope contract against, and "
            "the proof and severity policy. Call this before reviewing any code."
        ),
        "inputSchema": {"type": "object", "properties": {}},
        "handler": tool_audit_checklist,
    },
    {
        "name": "list_contracts",
        "description": (
            "List the in-scope Solidity source files in the audited repository. "
            "Call this first to see what contracts exist — the code is reachable only "
            "through these tools, not as files in your workspace."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "under": {
                    "type": "string",
                    "description": "Optional directory (repo-relative) to list, e.g. silo-vaults/contracts",
                }
            },
        },
        "handler": tool_list_contracts,
    },
    {
        "name": "read_file",
        "description": (
            "Read a source file from the audited repository by its path relative to the "
            "repo root (e.g. src/VulnBank.sol). Use list_contracts to find paths. Every "
            "line comes prefixed with its 1-based number and '| '; the header names the "
            "path to cite, the lines shown and the file's total."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Repo-relative file path, e.g. src/VulnBank.sol"},
                "start_line": {
                    "type": "integer",
                    "description": "1-based line to start from; long files are paged and the reply names the next start_line",
                },
                "end_line": {
                    "type": "integer",
                    "description": "Optional 1-based last line to show (inclusive); default the end of the file",
                },
            },
            "required": ["path"],
        },
        "handler": tool_read_file,
    },
    {
        "name": "trace_calls",
        "description": (
            "Trace one function: every line that calls something or writes state, in "
            "execution order, with internal and inherited callees expanded inline (file:line "
            "for each). Use it to see what runs before what: accrual vs balance changes, "
            "mint vs snapshot, checks vs external calls, token hooks."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Repo-relative file that defines the function"},
                "function": {"type": "string", "description": "Function name, e.g. deposit or _update"},
                "depth": {"type": "integer", "description": "Levels of internal calls to expand (0-3, default 2)"},
            },
            "required": ["path", "function"],
        },
        "handler": tool_trace_calls,
    },
    {
        "name": "function_matrix",
        "description": (
            "Table of every external/public state-changing function of the contracts in "
            "one file, inherited ones included: modifiers, guards, state writes with their "
            "operator, internal and external calls. Best effort; confirm each row with "
            "read_file."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Repo-relative file that declares the contract"},
            },
            "required": ["path"],
        },
        "handler": tool_function_matrix,
    },
    {
        "name": "list_functions",
        "description": (
            "Every external/public state-changing function of the in-scope contracts, "
            "inherited ones included, one line each: Contract.function(types), the "
            "file:line that defines it and its features (writes, transfers, external, "
            "access, payable). Best effort; confirm with read_file."
        ),
        "inputSchema": {"type": "object", "properties": {}},
        "handler": tool_list_functions,
    },
    {
        "name": "coverage_gaps",
        "description": (
            "The in-scope functions from list_functions that no trace_calls has traced "
            "yet in this audit, with file:line. Tracing a function with trace_calls "
            "(on its defining file or its contract's file) removes it."
        ),
        "inputSchema": {"type": "object", "properties": {}},
        "handler": tool_coverage_gaps,
    },
    {
        "name": "match_historical_exploits",
        "description": (
            "Match a suspect function against a corpus of real historical DeFi hacks "
            "and return the most similar ones with their root cause and attack steps. "
            "Call it once you have read a suspect function, anchored on that function, to "
            "seed leads ('this resembles hack X — check for <root cause> here'). A match is "
            "a lead to verify, not a finding on its own; confirm with code review and a "
            "proof. Advisory — proceeds if the corpus is down."
        ),
        "inputSchema": {
            "type": "object",
            "required": ["anchor"],
            "properties": {
                "anchor": {"type": "string", "description": "REQUIRED. The function you read and suspect, as Contract.function (e.g. Vault.withdraw) or path:function (e.g. src/Vault.sol:withdraw). Calls without a function that exists in the audited code are refused."},
                "hypothesis": {"type": "string", "description": "PREFERRED. Plain-language description of the suspected bug (e.g. 'liquidation fee charged on base collateral not the bonus — accounting error'). Matches on vulnerability class, not source syntax — far more useful than code matching."},
                "path": {"type": "string", "description": "Repo-relative file to match, e.g. contracts/AppTreasury.sol (fallback: code-pattern match)."},
                "code": {"type": "string", "description": "Alternatively, a raw code snippet to match (fallback: code-pattern match)."},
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
            "reports test_passed: true. Deploy local mocks for external dependencies "
            "inside the test; a mainnet fork is never required."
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
    {
        "name": "generate_report",
        "description": (
            "Render the desk's final findings into a branded CodeGuard PDF audit "
            "report in the customer repo. Call this as the LAST step of an audit, "
            "passing the complete findings write-up as Markdown. Returns the PDF path."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "report_markdown": {
                    "type": "string",
                    "description": "The complete audit report as Markdown (findings, severities, proofs, summary).",
                },
                "title": {"type": "string", "description": "Report title, e.g. 'Aave V3 Core — Security Audit'."},
                "subtitle": {"type": "string", "description": "Optional subtitle (scope / commit)."},
                "filename": {"type": "string", "description": "Optional bare PDF file name, e.g. aave-v3-audit.pdf"},
            },
            "required": ["report_markdown"],
        },
        "handler": tool_generate_report,
    },
    {
        "name": "verify_finding",
        "description": (
            "Independently review ONE proven finding with a fresh Claude pass that "
            "shares no context with the auditor. Pass the finding and its proof_file: "
            "the bridge RE-RUNS that proof itself, then hands the reviewer the pass/fail "
            "as ground truth. PROOF PRECEDENCE — a proof the bridge re-ran and saw pass "
            "is the strongest evidence; the reviewer may downgrade it ONLY by filing a "
            "concrete, cited proof_attack (not by arguing around a passing test). "
            "Returns the adversarial verdict PLUS a final_disposition you MUST honor: "
            "PROVEN_SEVERITY_HELD (proof stood — never ship below the claimed severity; "
            "a review may only raise it), CONTESTED_NEEDS_HUMAN (proof passed but the "
            "review landed a cited proof_attack — escalate to the operator, do not "
            "silently drop), or REVIEW_GOVERNS (no passing proof — the reviewer's verdict "
            "stands). Call this on every critical/high before finalizing; never drop a "
            "PROVEN_SEVERITY_HELD finding on the reviewer's argument alone."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "finding_title": {"type": "string", "description": "Short title of the finding."},
                "finding_description": {"type": "string", "description": "Root cause + impact, as written up."},
                "proof_file": {"type": "string", "description": "Repo-relative path to the Foundry proof, e.g. test/auditagent/proof-of-code/ProofX.sol — the bridge re-runs it for ground truth."},
                "severity": {"type": "string", "description": "Claimed severity (critical/high/medium/low)."},
                "proof_passed": {"type": "boolean", "description": "Fallback ONLY when no proof_file is given — whether the proof passed. Ignored when proof_file is present (the bridge re-runs it)."},
            },
            "required": ["finding_title", "finding_description"],
        },
        "handler": tool_verify_finding,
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
            "instructions": audit_checklist_text(),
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
