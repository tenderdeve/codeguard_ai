"""Side-by-side table of a contract's state-changing functions, without compiling."""

from __future__ import annotations

import re
from collections import defaultdict
from collections.abc import Callable
from dataclasses import dataclass, field

from mcp_bridge.call_trace import _CALL, _blank_comments, _bodies, _callee, _import_closure

_CONTRACT = re.compile(r"\b(abstract\s+)?(contract|library|interface)\s+(\w+)([^{;]*)\{")
_FUNCTION = re.compile(r"\bfunction\s+(\w+)\s*\(")
_HEADER_WORDS = {
    "external",
    "public",
    "internal",
    "private",
    "view",
    "pure",
    "payable",
    "virtual",
    "override",
}
_NOT_STATE = re.compile(
    r"^\s*(function|modifier|constructor|event|error|struct|enum|using|fallback|receive)\b"
)
_BRACKETS = r"\[(?:[^\[\]]|\[[^\]]*\])*\]"
_CHAIN = rf"((?:\s*{_BRACKETS}|\s*\.\s*(?!push\b|pop\b)\w+)*)"
_ASSIGN = re.compile(
    rf"(?<![\w.])([A-Za-z_]\w*){_CHAIN}\s*(\+=|-=|\*=|/=|%=|\|=|&=|\^=|<<=|>>=|=(?![=>]))"
)
_POSTFIX = re.compile(rf"(?<![\w.])([A-Za-z_]\w*){_CHAIN}\s*(\+\+|--)")
_PREFIX = re.compile(r"(\+\+|--)\s*([A-Za-z_]\w*)")
_DELETE = re.compile(r"\bdelete\s+([A-Za-z_]\w*)")
_ARRAY_OP = re.compile(rf"(?<![\w.])([A-Za-z_]\w*){_CHAIN}\s*\.\s*(push|pop)\s*\(")
_EXTERNAL = re.compile(
    r"(?:(?<![\w.])([A-Za-z_]\w*)|\))(?:\s*" + _BRACKETS + r")*\s*\.\s*(\w+)\s*(?:\{[^{}]*\}\s*)?\("
)
_NOT_RECEIVERS = {"abi", "super", "this", "type", "msg", "block", "tx", "bytes", "string"}
_UP, _DOWN = {"+=", "++", "push"}, {"-=", "--", "delete", "pop"}


@dataclass
class _Def:
    contract: str
    rel: str
    line: int
    name: str
    params: list[tuple[str, str]]
    visibility: str
    mutability: str
    modifiers: list[tuple[str, str]]
    body: str


@dataclass
class _Contract:
    kind: str
    rel: str
    bases: list[str]
    masked: str
    body: str


@dataclass
class _Row:
    fn: _Def
    guards: list[str] = field(default_factory=list)
    writes: dict[str, list[str]] = field(default_factory=dict)
    calls: list[str] = field(default_factory=list)
    checks: set[str] = field(default_factory=set)
    external: list[str] = field(default_factory=list)


def _close(text: str, i: int, open_ch: str = "(", close_ch: str = ")") -> int:
    depth = 0
    while i < len(text):
        depth += (text[i] == open_ch) - (text[i] == close_ch)
        if depth == 0:
            return i
        i += 1
    return len(text) - 1


def _split_top(text: str) -> list[str]:
    parts, depth, start = [], 0, 0
    for i, ch in enumerate(text):
        depth += (ch in "([{") - (ch in ")]}")
        if ch == "," and depth == 0:
            parts.append(text[start:i])
            start = i + 1
    parts.append(text[start:])
    return [p.strip() for p in parts if p.strip()]


def _squash(text: str, width: int = 90) -> str:
    text = re.sub(r"\s+", " ", text).strip()
    return text if len(text) <= width else text[: width - 3] + "..."


def _parse_def(contract: str, rel: str, line: int, body: str) -> _Def:
    m = _FUNCTION.search(body)
    end = _close(body, m.end() - 1)
    params = []
    for p in _split_top(body[m.end() : end]):
        toks = [t for t in p.split() if t not in {"memory", "calldata", "storage"}]
        params.append((toks[0], toks[-1] if len(toks) > 1 and toks[-1] != "payable" else ""))
    rest = body[end + 1 : body.index("{", end)]
    rest = re.sub(r"\breturns\s*\((?:[^()]|\([^()]*\))*\)", " ", rest)
    rest = re.sub(r"\boverride\s*\([^()]*\)", " ", rest)
    words = re.findall(r"(\w+)\s*(\((?:[^()]|\([^()]*\))*\))?", rest)
    visibility = next(
        (w for w, _ in words if w in {"external", "public", "internal", "private"}), ""
    )
    mutability = next((w for w, _ in words if w in {"view", "pure", "payable"}), "")
    modifiers = [(w, a) for w, a in words if w not in _HEADER_WORDS]
    return _Def(contract, rel, line, m.group(1), params, visibility, mutability, modifiers, body)


def _guards(body: str) -> list[str]:
    out = []
    for m in re.finditer(r"\b(require|assert)\s*\(", body):
        args = _split_top(body[m.end() : _close(body, m.end() - 1)])
        if args:
            out.append(_squash(args[0]))
    for m in re.finditer(r"\bif\s*\(", body):
        end = _close(body, m.end() - 1)
        if re.match(r"\s*\{?\s*revert\b", body[end + 1 :]):
            out.append(_squash("revert if " + body[m.end() : end]))
    return list(dict.fromkeys(out))


class _Closure:
    def __init__(self, files: dict[str, str], path: str):
        self.contracts: dict[str, _Contract] = {}
        self.local: list[str] = []
        for rel in _import_closure(path, files):
            text = _blank_comments(files.get(rel, ""))
            for m in _CONTRACT.finditer(text):
                start, end = m.end() - 1, _close(text, m.end() - 1, "{", "}")
                masked = re.sub(r"[^\n]", " ", text[:start]) + text[start : end + 1]
                inherits = re.split(r"\bis\b", m.group(4), maxsplit=1)
                bases = (
                    [
                        re.match(r"[\w.]*", b).group(0).split(".")[-1]
                        for b in _split_top(inherits[-1])
                    ]
                    if len(inherits) == 2
                    else []
                )
                self.contracts.setdefault(
                    m.group(3), _Contract(m.group(2), rel, bases, masked, text[start + 1 : end])
                )
                if rel == path and m.group(2) == "contract":
                    self.local.append(m.group(3))
        self._defs: dict[str, list[_Def]] = {}

    def lineage(self, name: str) -> list[str]:
        order, stack = [], [name]
        while stack:
            k = stack.pop(0)
            if k in order or k not in self.contracts:
                continue
            order.append(k)
            stack += list(reversed(self.contracts[k].bases))
        return [k for k in order if self.contracts[k].kind == "contract"]

    def defs(self, contract: str) -> list[_Def]:
        if contract not in self._defs:
            k = self.contracts[contract]
            self._defs[contract] = [
                _parse_def(contract, k.rel, line, body)
                for n in dict.fromkeys(_FUNCTION.findall(k.masked))
                for line, body in _bodies(k.masked, n)
            ]
        return self._defs[contract]

    def state_vars(self, lineage: list[str]) -> set[str]:
        out = set()
        for k in lineage:
            body = self.contracts[k].body
            depth, start = 0, 0
            for i, ch in enumerate(body):
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                    if depth == 0:
                        start = i + 1
                elif ch == ";" and depth == 0:
                    decl = body[start:i]
                    start = i + 1
                    if _NOT_STATE.match(decl) or re.search(r"\b(constant|immutable)\b", decl):
                        continue
                    names = re.findall(r"\w+", re.split(r"=(?!>)", decl, maxsplit=1)[0])
                    if len(names) >= 2:
                        out.add(names[-1])
        return out


def _writes(body: str, state: set[str]) -> list[tuple[str, str]]:
    found = [(m.start(), m.group(1), m.group(3)) for m in _ASSIGN.finditer(body)]
    found += [(m.start(), m.group(1), m.group(3)) for m in _POSTFIX.finditer(body)]
    found += [(m.start(), m.group(2), m.group(1)) for m in _PREFIX.finditer(body)]
    found += [(m.start(), m.group(1), "delete") for m in _DELETE.finditer(body)]
    found += [(m.start(), m.group(1), m.group(3)) for m in _ARRAY_OP.finditer(body)]
    return [(var, op) for _pos, var, op in sorted(found) if var in state]


def _build_row(
    c: _Closure, lineage: list[str], fn: _Def, state: set[str], libraries: set[str]
) -> _Row:
    row = _Row(fn, guards=_guards(fn.body))
    writes: dict[str, list[str]] = defaultdict(list)
    seen = {(fn.rel, fn.line)}

    def resolve(expr: str, owner: str) -> list[_Def]:
        name = _callee(expr)
        if not name:
            return []
        order = lineage
        if expr.replace(" ", "").startswith("super.") and owner in lineage:
            order = lineage[lineage.index(owner) + 1 :]
        for k in order:
            hits = [d for d in c.defs(k) if d.name == name]
            if hits:
                return hits[:3]
        return []

    def walk(d: _Def, level: int, via: str) -> None:
        for var, op in _writes(d.body.split("{", 1)[1], state):
            note = f"{op} via {via}" if via else op
            if note not in writes[var]:
                writes[var].append(note)
        if level >= 2:
            return
        for expr in dict.fromkeys(_CALL.findall(d.body.split("{", 1)[1])):
            for callee in resolve(expr, d.contract):
                if level == 0 and callee.name not in row.calls:
                    row.calls.append(callee.name)
                if level == 0 and (
                    callee.mutability not in {"view", "pure"} or _guards(callee.body)
                ):
                    row.checks.add(callee.name)
                if (callee.rel, callee.line) not in seen:
                    seen.add((callee.rel, callee.line))
                    walk(callee, level + 1, via or callee.name)

    walk(fn, 0, "")
    row.writes = dict(writes)
    for m in _EXTERNAL.finditer(fn.body.split("{", 1)[1]):
        recv, method = m.group(1), m.group(2)
        if recv in _NOT_RECEIVERS or recv in libraries or method in {"push", "pop"}:
            continue
        call = f"{recv or '(...)'}.{method}"
        if call not in row.external:
            row.external.append(call)
    return row


def _features(row: _Row) -> set[str]:
    return (
        {f"modifier {m}" for m, _ in row.fn.modifiers}
        | {f"guard `{g}`" for g in row.guards}
        | {f"call {c}" for c in row.checks}
    )


def _label(fn: _Def) -> str:
    return f"{fn.name}({','.join(t for t, _ in fn.params)})"


def _flags(rows: list[_Row]) -> list[str]:
    writers: dict[str, list[_Row]] = defaultdict(list)
    ops: dict[str, set[str]] = defaultdict(set)
    plain: dict[str, list[str]] = defaultdict(list)
    for row in rows:
        for var, notes in row.writes.items():
            writers[var].append(row)
            for note in notes:
                op = note.split()[0]
                ops[var].add(op)
                if op == "=" and _label(row.fn) not in plain[var]:
                    plain[var].append(_label(row.fn))

    gaps: dict[tuple[str, str], list[str]] = defaultdict(list)
    for var, ws in writers.items():
        for row in ws:
            others = [o for o in ws if o is not row]
            if not others:
                continue
            mine = _features(row)
            counts: dict[str, int] = defaultdict(int)
            for o in others:
                for f in _features(o):
                    counts[f] += 1
            for f, n in counts.items():
                if f not in mine and n * 2 >= len(others):
                    gaps[(_label(row.fn), f)].append(f"{var} {n}/{len(others)}")
    out = ["GUARD GAPS (writer lacks what most other writers of the same state have):"]
    out += [
        f"  {fn} lacks {f}  [other writers: {', '.join(v)}]" for (fn, f), v in sorted(gaps.items())
    ] or ["  none"]

    out.append("ONE-WAY STATE (only increased or only decreased by these functions):")
    one_way = []
    for var in sorted(ops):
        up, down = ops[var] & _UP, ops[var] & _DOWN
        if bool(up) != bool(down):
            also = f"; plain = in {', '.join(plain[var])}" if plain[var] else ""
            one_way.append(
                f"  {var}: {'increased' if up else 'decreased'} only ({', '.join(sorted(up | down))}){also}"
            )
    out += one_way or ["  none"]

    out.append("UNBOUNDED SETTERS (parameter stored with no guard naming it):")
    unbounded = []
    for row in rows:
        body = row.fn.body.split("{", 1)[1]
        checked = " ".join(row.guards + [a for _, a in row.fn.modifiers])
        for ptype, pname in row.fn.params:
            if not pname or ptype == "bool" or re.search(rf"\b{pname}\b", checked):
                continue
            for m in re.finditer(rf"(?<![\w.])([A-Za-z_]\w*){_CHAIN}\s*=\s*{pname}\s*;", body):
                if m.group(1) in writers:
                    unbounded.append(
                        f"  {_label(row.fn)}: {m.group(1)}{_squash(m.group(2), 40)} = {pname}"
                    )
    out += list(dict.fromkeys(unbounded)) or ["  none"]
    return out


def _row_text(contract: str, row: _Row) -> list[str]:
    fn = row.fn
    mods = ", ".join(m + (_squash(a, 40) if a else "") for m, a in fn.modifiers)
    where = f"{fn.rel}:{fn.line}" + (
        f" (inherited from {fn.contract})" if fn.contract != contract else ""
    )
    lines = [
        f"- {_label(row.fn)} {fn.visibility}{' ' + fn.mutability if fn.mutability else ''}"
        f"{' | mods: ' + mods if mods else ''} | {where}"
    ]
    if row.guards:
        lines.append(f"    guards: {' | '.join(row.guards)}")
    if row.writes:
        writes = "; ".join(f"{var} {', '.join(notes)}" for var, notes in row.writes.items())
        lines.append(f"    writes: {writes}")
    if row.calls:
        lines.append(f"    calls: {', '.join(row.calls)}")
    if row.external:
        lines.append(f"    external: {', '.join(row.external)}")
    return lines


def matrix(sources: Callable[[], list[tuple[str, str]]], path: str, limit: int) -> str:
    """Rows for every external/public state-changing function of the contracts in
    `path` (inherited ones included), then guard gaps, one-way state and unbounded
    setters across those rows."""
    c = _Closure(dict(sources()), path)
    if not c.local:
        raise LookupError(f"no contract declared in {path}")
    libraries = {k for k, v in c.contracts.items() if v.kind == "library"}
    out = [f"// function matrix for {path}: best effort, regex; confirm with read_file"]
    for contract in c.local:
        lineage = c.lineage(contract)
        state = c.state_vars(lineage)
        rows, keys = [], set()
        for k in lineage:
            for fn in c.defs(k):
                key = _label(fn)
                if key in keys:
                    continue
                keys.add(key)
                if fn.visibility in {"external", "public"} and fn.mutability not in {
                    "view",
                    "pure",
                }:
                    rows.append(_build_row(c, lineage, fn, state, libraries))
        out.append(f"\n== {contract} ({len(rows)} state-changing external/public functions)")
        out += _flags(rows)
        out.append("ROWS:")
        for row in rows:
            out += _row_text(contract, row)
    text = "\n".join(out)
    if len(text) > limit:
        text = (
            text[:limit]
            + "\n... [matrix truncated: call function_matrix on a file with one contract]"
        )
    return text
