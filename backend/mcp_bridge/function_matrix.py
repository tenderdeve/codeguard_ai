"""Side-by-side table of a contract's state-changing functions, without compiling."""

from __future__ import annotations

import re
from collections import defaultdict
from collections.abc import Callable
from dataclasses import dataclass, field

from mcp_bridge.call_trace import CALL, Index, bodies, callee, matching

_CONTRACT = re.compile(r"\b(abstract\s+)?(contract|library|interface)\s+(\w+)([^{;]*)\{")
_FUNCTION = re.compile(r"\bfunction\s+(\w+)\s*\(")
_USING = re.compile(r"\busing\s+([\w.]+)\s+for\b")
_VISIBILITY = {"external", "public", "internal", "private"}
_MUTABILITY = {"view", "pure", "payable"}
_INIT = {"initializer", "reinitializer", "onlyInitializing"}
_NOT_STATE = re.compile(
    r"^\s*(function|modifier|constructor|event|error|struct|enum|using|fallback|receive)\b"
)
_BRACKETS = r"\[(?:[^\[\]]|\[[^\]]*\])*\]"
_CHAIN = rf"((?:\s*{_BRACKETS}|\s*\.\s*(?!push\b|pop\b)\w+)*)"
_ROOT = r"(?<![\w.])([A-Za-z_]\w*)"
_WRITES = [
    (re.compile(rf"{_ROOT}{_CHAIN}\s*(\+=|-=|\*=|/=|%=|\|=|&=|\^=|<<=|>>=|=(?![=>]))"), 1, 2, 3),
    (re.compile(rf"{_ROOT}{_CHAIN}\s*(\+\+|--)"), 1, 2, 3),
    (re.compile(rf"(\+\+|--)\s*([A-Za-z_]\w*){_CHAIN}"), 2, 3, 1),
    (re.compile(rf"\b(delete)\s+([A-Za-z_]\w*){_CHAIN}"), 2, 3, 1),
    (re.compile(rf"{_ROOT}{_CHAIN}\s*\.\s*(push|pop)\s*\("), 1, 2, 3),
]
_EXTERNAL = re.compile(
    rf"(?:{_ROOT}|\))(?:\s*{_BRACKETS})*\s*\.\s*(\w+)\s*(?:\{{[^{{}}]*\}}\s*)?\("
)
_NOT_RECEIVERS = {"abi", "super", "this", "type", "msg", "block", "tx", "bytes", "string"}
_ACCESS = re.compile(r"only|auth|role|owner|admin|guardian|govern", re.I)
_MOVES_VALUE = {
    "transfer", "transferFrom", "safeTransfer", "safeTransferFrom", "sendValue", "send",
    "call", "mint", "burn", "_mint", "_burn",
}


@dataclass
class Def:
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
class Row:
    fn: Def
    guards: list[str] = field(default_factory=list)
    writes: dict[str, list[str]] = field(default_factory=dict)
    calls: list[str] = field(default_factory=list)
    external: list[str] = field(default_factory=list)
    reached: set[str] = field(default_factory=set)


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


def _parse_def(contract: str, rel: str, line: int, body: str) -> Def:
    m = _FUNCTION.search(body)
    end = matching(body, m.end() - 1)
    params = []
    for p in _split_top(body[m.end() : end]):
        toks = [t for t in p.split() if t not in {"memory", "calldata", "storage"}]
        params.append((toks[0], toks[-1] if len(toks) > 1 and toks[-1] != "payable" else ""))
    rest = body[end + 1 : body.index("{", end)]
    rest = re.sub(r"\breturns\s*\((?:[^()]|\([^()]*\))*\)", " ", rest)
    rest = re.sub(r"\boverride\s*\([^()]*\)", " ", rest)
    words = re.findall(r"(\w+)\s*(\((?:[^()]|\([^()]*\))*\))?", rest)
    keywords = _VISIBILITY | _MUTABILITY | {"virtual", "override"}
    return Def(
        contract,
        rel,
        line,
        m.group(1),
        params,
        next((w for w, _ in words if w in _VISIBILITY), ""),
        next((w for w, _ in words if w in _MUTABILITY), ""),
        [(w, a) for w, a in words if w not in keywords],
        body,
    )


def _inner(d: Def) -> str:
    return d.body.split("{", 1)[1]


def _guards(body: str) -> list[str]:
    out = []
    for m in re.finditer(r"\b(require|assert)\s*\(", body):
        args = _split_top(body[m.end() : matching(body, m.end() - 1)])
        if args:
            out.append(_squash(args[0]))
    for m in re.finditer(r"\bif\s*\(", body):
        end = matching(body, m.end() - 1)
        if re.match(r"\s*\{?\s*revert\b", body[end + 1 :]):
            out.append(_squash("revert if " + body[m.end() : end]))
    return list(dict.fromkeys(out))


def _access(root: str, chain: str) -> str:
    path = root
    for bracket, member in re.findall(rf"\s*({_BRACKETS})|\s*\.\s*(\w+)", chain):
        if not bracket:
            return f"{path}.{member}"
        path += "[]"
    return path


class _Contracts:
    def __init__(self, index: Index, path: str):
        self.kinds: dict[str, str] = {}
        self.bases: dict[str, list[str]] = {}
        self.spans: dict[str, tuple[str, str, str]] = {}
        self.local: list[str] = []
        self.using: set[str] = set()
        for rel in index.closure(path):
            text = index.text(rel)
            self.using.update(u.split(".")[-1] for u in _USING.findall(text))
            for m in _CONTRACT.finditer(text):
                name, start = m.group(3), m.end() - 1
                if name in self.kinds:
                    continue
                end = matching(text, start)
                inherits = re.split(r"\bis\b", m.group(4), maxsplit=1)
                bases = _split_top(inherits[1]) if len(inherits) == 2 else []
                self.kinds[name] = m.group(2)
                self.bases[name] = [re.match(r"[\w.]*", b).group(0).split(".")[-1] for b in bases]
                masked = re.sub(r"[^\n]", " ", text[:start]) + text[start : end + 1]
                self.spans[name] = (rel, masked, text[start + 1 : end])
                if rel == path and m.group(2) == "contract":
                    self.local.append(name)

    def lineage(self, name: str) -> list[str]:
        order, queue = [], [name]
        while queue:
            k = queue.pop(0)
            if k not in order and k in self.kinds:
                order.append(k)
                queue += reversed(self.bases[k])
        return [k for k in order if self.kinds[k] == "contract"]

    def defs(self, name: str) -> list[Def]:
        rel, masked, _body = self.spans[name]
        return [
            _parse_def(name, rel, line, body)
            for n in dict.fromkeys(_FUNCTION.findall(masked))
            for line, body in bodies(masked, n)
        ]

    def state_vars(self, lineage: list[str]) -> set[str]:
        out = set()
        for k in lineage:
            body = self.spans[k][2]
            depth = start = 0
            for i, ch in enumerate(body):
                depth += (ch == "{") - (ch == "}")
                if ch == "}" and depth == 0:
                    start = i + 1
                elif ch == ";" and depth == 0:
                    decl, start = body[start:i], i + 1
                    if _NOT_STATE.match(decl) or re.search(r"\b(constant|immutable)\b", decl):
                        continue
                    names = re.findall(r"\w+", re.split(r"=(?!>)", decl, maxsplit=1)[0])
                    if len(names) >= 2:
                        out.add(names[-1])
        return out

    def library_methods(self) -> set[str]:
        libraries = [k for k in self.using if self.kinds.get(k) == "library"]
        return {d.name for k in libraries for d in self.defs(k)}


def _build_row(index: Index, cs: _Contracts, fn: Def, state: set[str], skip: set[str]) -> Row:
    row = Row(fn, guards=_guards(fn.body))
    writes: dict[str, list[str]] = defaultdict(list)
    seen = {(fn.rel, fn.line)}

    def walk(d: Def, level: int, via: str) -> None:
        for pattern, root, chain, op in _WRITES:
            for m in pattern.finditer(_inner(d)):
                if m.group(root) in state:
                    note = f"{m.group(op)} via {via}" if via else m.group(op)
                    key = _access(m.group(root), m.group(chain))
                    if note not in writes[key]:
                        writes[key].append(note)
        exprs = dict.fromkeys(CALL.findall(_inner(d)))
        row.reached.update(e.split(".")[-1].strip() for e in exprs)
        if level >= 2:
            return
        for expr in exprs:
            name = callee(expr)
            parent = expr.replace(" ", "").startswith("super.")
            for rel, line, body in index.definitions(name, d.rel, parent)[:3] if name else []:
                sub = _parse_def("", rel, line, body)
                if level == 0 and sub.name not in row.calls:
                    row.calls.append(sub.name)
                if (rel, line) not in seen:
                    seen.add((rel, line))
                    walk(sub, level + 1, via or sub.name)

    walk(fn, 0, "")
    row.writes = dict(writes)
    for m in _EXTERNAL.finditer(_inner(fn)):
        recv, method = m.group(1), m.group(2)
        if recv in _NOT_RECEIVERS or recv in cs.kinds or method in skip:
            continue
        call = f"{recv or '(...)'}.{method}"
        if call not in row.external:
            row.external.append(call)
    return row


def label(fn: Def) -> str:
    return f"{fn.name}({','.join(t for t, _ in fn.params)})"


def features(row: Row) -> list[str]:
    """Generic risk features of a row: writes state, moves value, calls out, gated, payable."""
    fn = row.fn
    gated = any(_ACCESS.search(m) for m, _ in fn.modifiers) or any(
        "msg.sender" in g for g in row.guards
    )
    flags = {
        "writes": bool(row.writes),
        "transfers": bool(row.reached & _MOVES_VALUE),
        "external": bool(row.external),
        "access": gated,
        "payable": fn.mutability == "payable",
    }
    return [name for name, on in flags.items() if on]


def _row_text(contract: str, row: Row) -> list[str]:
    fn = row.fn
    mods = ", ".join(m + (_squash(a, 40) if a else "") for m, a in fn.modifiers)
    inherited = f" (inherited from {fn.contract})" if fn.contract != contract else ""
    lines = [
        f"- {label(fn)} {fn.visibility}{' ' + fn.mutability if fn.mutability else ''}"
        f"{' | mods: ' + mods if mods else ''} | {fn.rel}:{fn.line}{inherited}"
    ]
    if row.guards:
        lines.append(f"    guards: {' | '.join(row.guards)}")
    if row.writes:
        lines.append(
            "    writes: " + "; ".join(f"{k} {', '.join(n)}" for k, n in row.writes.items())
        )
    if row.calls:
        lines.append(f"    calls: {', '.join(row.calls)}")
    if row.external:
        lines.append(f"    external: {', '.join(row.external)}")
    return lines


def rows(sources: Callable[[], list[tuple[str, str]]], path: str) -> dict[str, list[Row]]:
    """Per contract declared in `path`, a row for every external/public state-changing
    function, inherited ones included, initializers left out."""
    index = Index(sources, path)
    cs = _Contracts(index, path)
    if not cs.local:
        raise LookupError(f"no contract declared in {path}")
    skip = cs.library_methods() | {"push", "pop"}
    out: dict[str, list[Row]] = {}
    for contract in cs.local:
        lineage = cs.lineage(contract)
        state = cs.state_vars(lineage)
        keys = set()
        out[contract] = []
        for k in lineage:
            for fn in cs.defs(k):
                if label(fn) in keys:
                    continue
                keys.add(label(fn))
                if (
                    fn.visibility in {"external", "public"}
                    and fn.mutability not in {"view", "pure"}
                    and not _INIT & {m for m, _ in fn.modifiers}
                ):
                    out[contract].append(_build_row(index, cs, fn, state, skip))
    return out


def matrix(sources: Callable[[], list[tuple[str, str]]], path: str, limit: int) -> str:
    """The rows of `path` as text, one block per contract."""
    out = [f"// function matrix for {path}: best effort, regex; confirm with read_file"]
    for contract, mine in rows(sources, path).items():
        out.append(f"\n== {contract} ({len(mine)} state-changing external/public functions)")
        for row in mine:
            out += _row_text(contract, row)
    text = "\n".join(out)
    if len(text) > limit:
        hint = "\n... [matrix truncated: call function_matrix on a file with one contract]"
        text = text[:limit] + hint
    return text
