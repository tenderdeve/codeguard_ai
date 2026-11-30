"""One generic audit lesson per finding, extracted with the local `claude` CLI.

The CLI runs on the operator's Claude Code login with user settings only; API
keys and third-party provider settings are removed from its environment so a
call never falls through to API billing.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from dataclasses import dataclass

from core.integrations.lessons.c4_reports import Finding, Report

MODEL = "sonnet"
MAX_FINDING_CHARS = 12_000
CALL_TIMEOUT_SECS = 300
_BILLING_ENV = {
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
}
_BILLING_ENV_PREFIXES = ("AWS_", "GOOGLE_")

SYSTEM_PROMPT = """You turn one smart-contract audit finding into a reusable audit lesson.
The lesson must apply to any codebase with the same flaw. Never name the audited
project, its contracts, tokens, functions, wardens or repository; describe the
roles generically ("contract A", "the token", "the pool").
Fields:
- title: one line naming the vulnerability shape.
- pattern: two to four sentences on the code shape and why it breaks.
- preconditions: the conditions that must hold for it to be exploitable.
- check: what an auditor reads or tests to confirm or rule it out in new code.
Return only the JSON object."""

LESSON_SCHEMA = {
    "type": "object",
    "properties": {
        "title": {"type": "string"},
        "pattern": {"type": "string"},
        "preconditions": {"type": "array", "items": {"type": "string"}},
        "check": {"type": "string"},
    },
    "required": ["title", "pattern", "preconditions", "check"],
    "additionalProperties": False,
}


class ExtractionError(RuntimeError):
    pass


@dataclass(frozen=True)
class Extraction:
    lesson: dict
    cost_usd: float


def source_id(report: Report, finding: Finding) -> str:
    return f"c4:{report.contest}:{finding.id}"


def finding_prompt(finding: Finding) -> str:
    return (
        f"Severity: {finding.severity}\nTitle: {finding.title}\n\n"
        f"{finding.body[:MAX_FINDING_CHARS]}"
    )


def cli_command(claude_bin: str) -> list[str]:
    return [
        claude_bin,
        "-p",
        "--model",
        MODEL,
        "--output-format",
        "json",
        "--json-schema",
        json.dumps(LESSON_SCHEMA),
        "--system-prompt",
        SYSTEM_PROMPT,
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--setting-sources",
        "user",
    ]


def _subscription_env() -> dict[str, str]:
    return {
        k: v
        for k, v in os.environ.items()
        if k not in _BILLING_ENV and not k.startswith(_BILLING_ENV_PREFIXES)
    }


def parse_cli_output(stdout: str) -> tuple[dict, float]:
    try:
        envelope = json.loads(stdout)
    except json.JSONDecodeError as exc:
        raise ExtractionError(f"claude CLI printed non-JSON output: {exc}") from exc
    if envelope.get("is_error"):
        raise ExtractionError(f"claude CLI error: {str(envelope.get('result'))[:200]}")
    cost = float(envelope.get("total_cost_usd") or 0.0)
    lesson = envelope.get("structured_output")
    if not isinstance(lesson, dict):
        raise ExtractionError("claude CLI returned no structured lesson")
    missing = [k for k in LESSON_SCHEMA["required"] if not lesson.get(k)]
    if missing:
        raise ExtractionError(f"lesson missing {', '.join(missing)}")
    return lesson, cost


def extract_lesson(report: Report, finding: Finding, terms_sha256: str) -> Extraction:
    binary = shutil.which("claude")
    if not binary:
        raise ExtractionError("claude CLI not found on PATH")
    try:
        proc = subprocess.run(
            cli_command(binary),
            input=finding_prompt(finding),
            capture_output=True,
            text=True,
            timeout=CALL_TIMEOUT_SECS,
            env=_subscription_env(),
        )
    except subprocess.TimeoutExpired as exc:
        raise ExtractionError(f"claude CLI timed out after {CALL_TIMEOUT_SECS}s") from exc
    if proc.returncode != 0 and not proc.stdout.strip():
        raise ExtractionError(f"claude CLI exited {proc.returncode}: {proc.stderr[:200]}")
    lesson, cost = parse_cli_output(proc.stdout)
    lesson = {
        **lesson,
        "severity": finding.severity,
        "source_id": source_id(report, finding),
        "source_url": finding.url or report.url,
        "report_date": report.report_date,
        "terms_sha256": terms_sha256,
    }
    return Extraction(lesson=lesson, cost_usd=cost)
