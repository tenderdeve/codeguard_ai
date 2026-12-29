"""Append-only record of what the audit tools did, one JSON object per line."""

from __future__ import annotations

import json
import os
import re
import threading
import time
import uuid
from pathlib import Path
from typing import Any

_LOCK = threading.Lock()
_TEXT_LIMIT = 40_000
_FIELD = re.compile(r"^([a-z_]+): (.*)$", re.MULTILINE)
_ARGS = {
    "read_file": ("path",),
    "forge_test": ("match_path", "match_test", "match_contract"),
    "create_proof_of_code_and_test": ("filename", "proof_code"),
    "verify_finding": ("finding_title", "finding_description", "severity", "proof_file"),
    "generate_report": ("title", "report_markdown", "filename"),
}


def _clip(value: Any) -> Any:
    return value[:_TEXT_LIMIT] if isinstance(value, str) else value


def _result_fields(tool: str, text: str) -> dict[str, Any]:
    head, _, body = text.partition("\n\n")
    fields = dict(_FIELD.findall(head))
    if tool == "create_proof_of_code_and_test":
        return {
            "proof_file": fields.get("proof_file"),
            "passed": fields.get("test_passed") == "true",
            "ran": fields.get("tests_executed") == "true",
            "output": text[-6000:],
        }
    if tool == "verify_finding":
        try:
            review = json.loads(body)
        except json.JSONDecodeError:
            review = {}
        return {
            "proof_passed": (fields.get("proof_passed") or "").startswith("true"),
            "disposition": fields.get("final_disposition"),
            "reasoning": review.get("reasoning") if isinstance(review, dict) else None,
        }
    if tool == "generate_report":
        return {"report_file": Path(fields.get("report_pdf") or "").name or None}
    return {}


def _append(entry: dict[str, Any]) -> None:
    path = os.environ.get("AUDIT_MCP_ACTIVITY")
    if not path:
        return
    target = Path(os.environ.get("AUDIT_MCP_ROOT") or "").name
    line = json.dumps({"at": int(time.time() * 1000), "target": target, **entry})
    with _LOCK, open(path, "a", encoding="utf-8") as log:
        log.write(line + "\n")


def started(tool: str, args: dict[str, Any]) -> str:
    call = uuid.uuid4().hex[:12]
    picked = {key: _clip(args[key]) for key in _ARGS.get(tool, ()) if args.get(key)}
    _append({"call": call, "tool": tool, "status": "started", "args": picked})
    return call


def finished(call: str, tool: str, text: str, is_error: bool) -> None:
    result = {"error": text[:600]} if is_error else _result_fields(tool, text)
    _append({"call": call, "tool": tool, "status": "error" if is_error else "done", "result": result})
