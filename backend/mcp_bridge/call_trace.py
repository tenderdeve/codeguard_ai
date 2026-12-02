"""Ordered call and state-write trace of a Solidity function, without compiling."""

from __future__ import annotations

import re
from collections.abc import Callable

_COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.S)
CALL = re.compile(r"(?<![\w.])((?:[A-Za-z_]\w*\s*\.\s*)*[A-Za-z_]\w*)\s*(?:\{[^{}]*\}\s*)?\(")
_WRITE = re.compile(r"(?<![=!<>])(?:\+=|-=|\*=|/=|\|=|&=|=(?!=)|\+\+|--)|\bdelete\b")
_NOT_CALLS = {
    "if", "for", "while", "return", "returns", "emit", "new", "function", "modifier",
    "mapping", "assembly", "unchecked", "catch", "try", "abi", "type", "keccak256",
    "payable", "address", "bool", "string", "bytes", "uint", "int", "require",
    "assert", "revert",
}
_ELEMENTARY = re.compile(r"^(u?int\d*|bytes\d*)$")
_IMPORT = re.compile(r"""\bimport\b[^;]*?["']([^"']+\.sol)["']""")


def import_closure(path: str, files: dict[str, str]) -> list[str]:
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


def matching(text: str, i: int) -> int:
    """Index of the bracket closing the one at `text[i]`, or len(text)."""
    open_ch = text[i]
    close_ch = {"(": ")", "{": "}", "[": "]"}[open_ch]
    depth = 0
    for j in range(i, len(text)):
        depth += (text[j] == open_ch) - (text[j] == close_ch)
        if depth == 0:
            return j
    return len(text)


def blank_comments(text: str) -> str:
    return _COMMENT.sub(lambda m: re.sub(r"[^\n]", " ", m.group(0)), text)


def bodies(text: str, name: str) -> list[tuple[int, str]]:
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
        i = matching(text, i)
        out.append((text.count("\n", 0, m.start()) + 1, text[m.start() : i + 1]))
    return out


class Index:
    """Comment-blanked sources and import closures, resolved lazily from `sources`."""

    def __init__(self, sources: Callable[[], list[tuple[str, str]]], root: str):
        self._sources, self.root = sources, root
        self._files: dict[str, str] | None = None
        self._texts: dict[str, str] = {}
        self._closures: dict[str, list[str]] = {}

    @property
    def files(self) -> dict[str, str]:
        if self._files is None:
            self._files = dict(self._sources())
        return self._files

    def text(self, rel: str) -> str:
        if rel not in self._texts:
            self._texts[rel] = blank_comments(self.files.get(rel, ""))
        return self._texts[rel]

    def closure(self, rel: str) -> list[str]:
        if rel not in self._closures:
            self._closures[rel] = import_closure(rel, self.files)
        return self._closures[rel]

    def definitions(
        self, name: str, prefer: str, parent: bool = False
    ) -> list[tuple[str, int, str]]:
        """(file, line, body) of `name`: the root file first, then `prefer`'s imports
        nearest first; with `parent`, only files `prefer` imports."""
        closure = self.closure(prefer)
        order = closure[1:] if parent else dict.fromkeys([self.root, *closure])
        for rel in order:
            if not re.search(rf"function\s+{re.escape(name)}\b", self.files.get(rel, "")):
                continue
            found = [(rel, line, body) for line, body in bodies(self.text(rel), name)]
            if found:
                return found
        return []


def callee(expr: str) -> str | None:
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
    definitions = Index(sources, path).definitions

    lines_out: list[str] = []
    seen: set[tuple[str, int]] = set()

    def walk(rel: str, line: int, body: str, level: int) -> None:
        pad = "  " * level
        for offset, row in enumerate(body.split("\n")):
            calls = [c for c in CALL.findall(row) if c.split(".")[0].strip() not in {"function", "returns"}]
            if offset == 0:
                continue
            if not calls and not _WRITE.search(row):
                continue
            lines_out.append(f"{pad}{rel}:{line + offset}  {row.strip()}")
            if level >= depth:
                continue
            for expr in calls:
                name = callee(expr)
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
        lines_out.append(f"// {rel}:{line}  {re.sub(r'\s+', ' ', header)}")
        walk(rel, line, body, 0)
    out = "\n".join(lines_out)
    if len(out) > limit:
        out = out[:limit] + "\n... [trace truncated: call trace_calls with depth=1, or on a callee]"
    return out
