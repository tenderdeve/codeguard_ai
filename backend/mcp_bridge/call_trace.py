"""Ordered call and state-write trace of a Solidity function, without compiling."""

from __future__ import annotations

import re
from collections.abc import Callable

_COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.S)
_CALL = re.compile(r"(?<![\w.])((?:[A-Za-z_]\w*\s*\.\s*)*[A-Za-z_]\w*)\s*(?:\{[^{}]*\}\s*)?\(")
_WRITE = re.compile(r"(?<![=!<>])(?:\+=|-=|\*=|/=|\|=|&=|=(?!=)|\+\+|--)|\bdelete\b")
_NOT_CALLS = {
    "if", "for", "while", "return", "returns", "emit", "new", "function", "modifier",
    "mapping", "assembly", "unchecked", "catch", "try", "abi", "type", "keccak256",
    "payable", "address", "bool", "string", "bytes", "uint", "int", "require",
    "assert", "revert",
}
_ELEMENTARY = re.compile(r"^(u?int\d*|bytes\d*)$")
_IMPORT = re.compile(r"""\bimport\b[^;]*?["']([^"']+\.sol)["']""")


def _import_closure(path: str, files: dict[str, str]) -> list[str]:
    """`path` and every file it imports, transitively, nearest first. Non-relative
    imports resolve to the file with the longest matching path suffix."""
    order, queue = [path], [path]
    while queue:
        rel = queue.pop(0)
        base = rel.rsplit("/", 1)[0] if "/" in rel else ""
        for spec in _IMPORT.findall(files.get(rel, "")):
            if spec.startswith("."):
                parts: list[str] = base.split("/") if base else []
                for seg in spec.split("/"):
                    if seg == "..":
                        parts = parts[:-1]
                    elif seg != ".":
                        parts.append(seg)
                hit = "/".join(parts) if "/".join(parts) in files else None
            else:
                tail = spec.split("/")
                hit, best = None, 0
                for cand in files:
                    cparts = cand.split("/")
                    n = 0
                    while n < min(len(tail), len(cparts)) and tail[-1 - n] == cparts[-1 - n]:
                        n += 1
                    if n > best:
                        hit, best = cand, n
            if hit and hit not in order:
                order.append(hit)
                queue.append(hit)
    return order


def _blank_comments(text: str) -> str:
    return _COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m.group(0)), text)


def _bodies(text: str, name: str) -> list[tuple[int, str]]:
    """(first line number, body text) of every `function name(` with a body."""
    out = []
    for m in re.finditer(rf"\bfunction\s+{re.escape(name)}\s*\(", text):
        depth, i = 0, m.end() - 1
        while i < len(text):
            ch = text[i]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            elif depth == 0 and ch in "{;":
                break
            i += 1
        if i >= len(text) or text[i] == ";":
            continue
        depth = 0
        while i < len(text):
            depth += {"{": 1, "}": -1}.get(text[i], 0)
            if depth == 0:
                break
            i += 1
        out.append((text.count("\n", 0, m.start()) + 1, text[m.start() : i + 1]))
    return out


def _callee(expr: str) -> str | None:
    """Name to expand for an internal call, or None for external/builtin calls."""
    parts = [p.strip() for p in expr.split(".")]
    if len(parts) == 2 and parts[0] in {"super", "this"}:
        return parts[1]
    if len(parts) != 1:
        return None
    name = parts[0]
    if name in _NOT_CALLS or _ELEMENTARY.match(name) or name[0].isupper():
        return None
    return name


def trace(
    sources: Callable[[], list[tuple[str, str]]],
    path: str,
    function: str,
    depth: int,
    limit: int,
) -> str:
    """Trace `function` in `path`: each line with a call or a state write, in source
    order, internal callees expanded up to `depth` levels."""
    cache: dict[str, str] = {}
    files: dict[str, str] | None = None
    closures: dict[str, list[str]] = {}

    def text_of(rel: str, raw: str) -> str:
        if rel not in cache:
            cache[rel] = _blank_comments(raw)
        return cache[rel]

    def definitions(name: str, prefer: str, parent: bool = False) -> list[tuple[str, int, str]]:
        nonlocal files
        if files is None:
            files = dict(sources())
        if prefer not in closures:
            closures[prefer] = _import_closure(prefer, files)
        order = closures[prefer][1:] if parent else dict.fromkeys([path, *closures[prefer]])
        for rel in order:
            raw = files.get(rel, "")
            if not re.search(rf"function\s+{re.escape(name)}\b", raw):
                continue
            found = [(rel, line, body) for line, body in _bodies(text_of(rel, raw), name)]
            if found:
                return found
        return []

    lines_out: list[str] = []
    seen: set[tuple[str, int]] = set()

    def walk(rel: str, line: int, body: str, level: int) -> None:
        pad = "  " * level
        for offset, row in enumerate(body.split("\n")):
            calls = [c for c in _CALL.findall(row) if c.split(".")[0].strip() not in {"function", "returns"}]
            if offset == 0:
                continue
            if not calls and not _WRITE.search(row):
                continue
            lines_out.append(f"{pad}{rel}:{line + offset}  {row.strip()}")
            if level >= depth:
                continue
            for expr in calls:
                name = _callee(expr)
                parent = expr.replace(" ", "").startswith("super.")
                if not name or (name == function and level == 0 and not parent):
                    continue
                for drel, dline, dbody in definitions(name, rel, parent)[:3]:
                    if (drel, dline) in seen:
                        lines_out.append(f"{pad}  -> {name} at {drel}:{dline} (shown above)")
                        continue
                    seen.add((drel, dline))
                    lines_out.append(f"{pad}  -> {name}  ({drel}:{dline})")
                    walk(drel, dline, dbody, level + 1)

    roots =[d for d in definitions(function, path) if d[0] == path]
    if not roots:
        raise LookupError(f"no function {function!r} with a body in {path}")
    for rel, line, body in roots:
        seen.add((rel, line))
        header = body.split("{", 1)[0].strip().replace("\n", " ")
        signature = re.sub(r"\s+", " ", header)
        lines_out.append(f"// {rel}:{line}  {signature}")
        walk(rel, line, body, 0)
    out = "\n".join(lines_out)
    if len(out) > limit:
        out = out[:limit] + "\n... [trace truncated: call trace_calls with depth=1, or on a callee]"
    return out
