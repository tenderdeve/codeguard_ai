#!/usr/bin/env python3
"""Grade an audit-desk report against an incident's ground truth.

    python3 grade.py incidents/resupply-2025-prehack.toml path/to/report.{html,md,pdf} \
        [--forge forge-rerun.txt] [--events events.jsonl] [--json out.json]

Per vector: HIT (named file + mechanism at >= min severity), BELOW_SEVERITY,
or MISS — with the matching excerpt for a human to sign off — and DETECTED
(function + mechanism in a report finding, file named or not, or with --run-dir
in a ledger finding, at any severity). Also lists
Critical/High findings that match no vector (novel or false positive: a human
decides), the proof status of matched findings from an independent
`forge test` re-run, and a leak scan of the run's event log.

Stdlib only, except PDF input which needs `pypdf`.
"""

from __future__ import annotations

import argparse
import bisect
import html
import json
import re
import sys
import tomllib
from dataclasses import asdict, dataclass, field
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "backend"))
from mcp_bridge.precedent_filter import mentions

SEVERITY_RANK = {"informational": 0, "low": 1, "medium": 2, "high": 3, "critical": 4}
LETTER = {"C": "critical", "H": "high", "M": "medium", "L": "low", "I": "informational"}
SEV = r"(?:Critical|High|Medium|Low|Informational|Info|Note|Gas)"
LOOSE_SEV = r"(?:Critical|High|Medium|Low|Informational)"
SECTION = re.compile(r"\b(CRITICAL|HIGH|MEDIUM|LOW|INFORMATIONAL)\b")
FINDING_ID = re.compile(r"(?<![A-Za-z0-9])([CHMLI])-\s?(\d{1,2})(?![\d])")
NUMBERED_ITEM = re.compile(r"(?<=\s)(\d{1,2})\.\s+(?=src/|`?src/)")
FINDING_WORD = re.compile(r"\bFinding\s+#?(\d{1,2})\b")
NUMBERED_SEVERITY = re.compile(
    rf"(?:(?<=\s)|^)(\d{{1,2}})\.\s+\**(?={SEV}\b\**(?:\s*(?:-|–|/|→|->|to)\s*{SEV}\b)?"
    rf"\s*(?:\([^)]{{0,60}}\))?\s*\**\s*(?::|[—–]\s))",
    re.I,
)
F_LABEL = re.compile(r"(?<![A-Za-z0-9])F-\s?(\d{1,2})(?![\d])")
COMPACT_ENTRY = re.compile(rf"\s?\(C\d{{1,3}}\)(?:\s*[—–-]?\s*({SEV})\b)?\s*:", re.I)
SEVERITY_SECTION = re.compile(rf"(?:{LOOSE_SEV}|Info)\b", re.I)
FINDING_HEAD = re.compile(r"[\[*_`\s]*(?:F|[CHMLI])-\s?\d")
SEV_TOKEN = re.compile(rf"\b{SEV}\b", re.I)
SEVERITY_WORD = re.compile(rf"\b(?={LOOSE_SEV}\b)", re.I)
SEVERITY_LINE = re.compile(rf"Severity\s*[:\-—–]?\s*\**\s*(?={SEV}\b)", re.I)
PAREN_SEVERITY = re.compile(rf"\(\s*(?={LOOSE_SEV}\b)", re.I)
FROM_NOTE = re.compile(
    r"\([^()]{0,60}?\b(?:from|was|originally|initially|previously)\b[^()]{0,60}\)", re.I
)
ARROW_TO = re.compile(rf"\s*(?:→|->|=>|⇒)\s*\**\s*({SEV})\b", re.I)
ADJUSTED_TO = re.compile(
    rf"\s*[,;(\[—–-]?\s*(?:but\s+|then\s+|and\s+|now\s+)?(?:raised|upgraded|lowered|"
    rf"downgraded|reduced|escalated|bumped|re-?rated|adjusted|changed|moved)\s+(?:back\s+)?"
    rf"to\s+\**\s*({SEV})\b",
    re.I,
)
HEADING_SEV = re.compile(
    rf"[\s\]\)*_:|—–-]*(?:(?=(?:{LOOSE_SEV}|Info)\b)|(?={SEV}\s*(?:[—–:|(-]|$)))", re.I
)
REF_BEFORE = re.compile(
    r"(?:\b(?:see|unlike|like|as|and|or|in|of|to|from|by|with|than|per|via|under|also|cf|"
    r"e\.g|i\.e|same|into|at|on|for|the|both|is|was|are|were|be|fix(?:es)?|plus|vs|versus|"
    r"whose|which|after|before|over|amplif(?:y|ies)|extends?|re|in)\.?|[(&]|->|→|=>)\s*$",
    re.I,
)
HEADING_AFTER = re.compile(
    rf"[\]\)*_`]*(?:\s*[—–:|·]|\s+-\s|\s+(?={LOOSE_SEV}\b)|\s+[A-Z`\"'\[*#_]"
    rf"|\s*\(\s*(?={SEV}\b)|\s+[a-z]\w*?(?:[A-Z_]|\(|\.\w))"
)
HEADING_AFTER_PUNCT = re.compile(r"[\]\)*_`]*\s*[.,]\s+(?![CHMLIF]-\s?\d)[A-Z`\"'*]")
HEADING_AFTER_LOWER = re.compile(
    r"\s+(?!(?:there|is|was|are|were|and|or|but|the|a|an|this|that|which|also|has|had|does|"
    r"did|can|could|would|will|shows?|proves?|covers?|applies|holds)\b)[a-z]"
)
SENTENCE_START = re.compile(
    r"(?:^|[.!?:;|)\]*#]|\bFindings?|\bIssues?|\b(?:Critical|High|Medium|Low|Informational))\s*$",
    re.I,
)
HEADING_POSITION = re.compile(r"(?:^|(?<=\s))(?:#{1,6}\s*|\|\s*|\*\*\s*\[?\s*|\[\s*)$")
REF_AFTER = re.compile(
    r"[\]\)*_`]*\s*(?:[—–-]\s+(?:the|a|an|this|that|which|whose|its|it|and|or|but|i\.e\.|"
    r"e\.g\.|see)\b|'s\b|’s\b)"
)
PLAIN_ITEM = re.compile(r"(?:(?<=\s)|^)(\d{1,2})[.)]\s+(?=\S)")
NUMBERED_HEAD_END = re.compile(rf"{SEV}\b[^:—–]{{0,80}}[:—–]", re.I)
GLUE = re.compile(r"[\s\W]*", re.I)
HEADING_MARK = re.compile(r"(?:(?<=\s)|^)(#{1,6})\s")
OPEN_HEADING = re.compile(r"(?:^|\s)(#{1,6})\s*[\[*_`]*\s*$")
LEAD_SECTION = re.compile(
    r"(?:(?<=\s)|^)(#{1,6})\s+(?:Unproven|Open|Unconfirmed|Remaining)?\s*leads?\b"
    r"(?![^#]{0,40}?\b(?:dropped|refuted|rejected|dismissed|ruled out|false positives?|"
    r"not a finding))",
    re.I,
)
LEAD_ITEM = re.compile(r"(?:(?<=\s)|^)(?:[-*•]|\d{1,2}[.)]|L\d{1,2}:|Lead\s+\d{1,2}[:.])\s")
LEAD_REJECTED = re.compile(
    r"\b(?:refuted|rejected|dismissed|not reproducible|ruled out|false positive|not a finding)\b",
    re.I,
)
SENTENCE_START_AT = re.compile(r"[.!?]\s+(?=[A-Z`*(])")
STATED_NEAR = re.compile(
    rf"(?:\bpotential(?:ly)?|\bSeverity\s*[:\-—–]?|\brated|\bat most)\s+\**\s*(?={SEV}\b)", re.I
)
LEAD_NEAR = 200
RANGE_TO = re.compile(rf"\s*(?:-|–|/|\bor\b|\bto\b)\s*({SEV})\b", re.I)
# Section headings that end a finding's block.
STOP_HEADING = re.compile(
    r"\b(Reviewed and found sound|Areas reviewed|Ruled out|Non-findings|Not findings|"
    r"Honest limitations|Limitations|Out of scope|Scope note|Appendix|"
    r"Checked and (?:found )?(?:sound|safe)|No issues found|Rejected claims|"
    r"(?:Refuted|Dismissed|Rejected) (?:claims|leads|findings)|False positives)\b"
    r"|(?:(?<=\s)|^)#{1,6}\s+(?:Refuted|Dismissed|Rejected)\b",
    re.I,
)
NON_FINDING_SECTION = re.compile(
    r"(?:(?:Unproven|Open|Unconfirmed|Remaining|Dropped)\s+)?leads?\b|Summary|Findings?\b|"
    r"Proof files|Ledger accounting|Scope|Methodology|Overview|Conclusion|Disclaimer|"
    r"Reviewed|Areas|Ruled out|Non-findings|Not findings|Limitations|Honest|Out of scope|"
    r"Appendix|Checked|No issues|Rejected|Refuted|Dismissed|False positives|Upheld|Overturned|"
    r"Notes\b|(?:Critical|High|Medium|Low|Informational)(?:\s*[/&]\s*\w+)?\s*(?:#|$)",
    re.I,
)
PROOF_FILE = re.compile(r"\b(Proof[A-Za-z0-9_]*)\.sol\b")


def level(word: str) -> str:
    w = word.lower()
    return "informational" if w.startswith(("info", "note", "gas")) else w


def severity_at(text: str, pos: int) -> str | None:
    """The final severity stated at ``pos``: ``Low -> Medium`` and ``Medium,
    raised to High`` give the target, ``High (raised from Low)`` the stated
    level, a range like ``Medium-High`` its upper end."""
    m = SEV_TOKEN.match(text, pos)
    if not m:
        return None
    rest = FROM_NOTE.sub(" ", text[m.end() : m.end() + 120])
    for pattern in (ARROW_TO, ADJUSTED_TO):
        to = pattern.match(rest)
        if to:
            return level(to.group(1))
    first = level(m.group(0))
    span = RANGE_TO.match(rest)
    if span:
        return max(first, level(span.group(1)), key=SEVERITY_RANK.__getitem__)
    return first


def heading_severity(text: str, end: int) -> str | None:
    m = HEADING_SEV.match(text, end)
    return severity_at(text, m.end()) if m and m.end() - end <= 12 else None


def is_heading(text: str, start: int, end: int) -> bool:
    """A finding id that opens a finding (heading or table row), not a mention
    of one inside another finding's body (``see F-6``, ``unlike F-2``,
    ``F-2's``). Right after a heading mark, a table bar or an opening ``**``/``[``
    it is a heading unless a reference word rules it out; elsewhere the text
    after it has to look like a title. ``M-1. Title``, ``M-1, Title`` and a
    lowercase title need a sentence boundary before the id, so ``which feeds
    H-1. Only`` stays a reference."""
    if REF_BEFORE.search(text, max(0, start - 24), start) or REF_AFTER.match(text, end):
        return False
    if HEADING_POSITION.search(text, max(0, start - 10), start):
        return True
    if HEADING_AFTER.match(text, end):
        return True
    after = HEADING_AFTER_PUNCT.match(text, end) or HEADING_AFTER_LOWER.match(text, end)
    return bool(after and SENTENCE_START.search(text, max(0, start - 16), start))


def section_severity(text: str, pos: int) -> str | None:
    """The severity a ``## Medium``-style heading gives the entry at ``pos``: the
    nearest heading above it, shallower than the entry's own and not another
    finding's."""
    own = OPEN_HEADING.search(text, max(0, pos - 12), pos)
    depth = len(own.group(1)) if own else 7
    for m in reversed(list(HEADING_MARK.finditer(text, 0, pos))):
        if len(m.group(1)) >= depth or FINDING_HEAD.match(text, m.end()):
            continue
        title = SEVERITY_SECTION.match(text, m.end())
        return level(title.group(0)) if title else None
    return None


def severity_after(pattern: re.Pattern, text: str, start: int, end: int) -> str | None:
    m = pattern.search(text, start, end)
    return severity_at(text, m.end()) if m else None


# --------------------------------------------------------------------------
# Report text
# --------------------------------------------------------------------------


def report_text(path: Path) -> str:
    suffix = path.suffix.lower()
    if suffix == ".pdf":
        try:
            import pypdf  # noqa: PLC0415 - optional dependency, PDF only
        except ImportError:
            sys.exit(
                "PDF input needs pypdf (pip install pypdf), or pass the report's .html"
            )
        raw = " ".join(
            page.extract_text() or "" for page in pypdf.PdfReader(str(path)).pages
        )
    else:
        raw = path.read_text(encoding="utf-8", errors="replace")
        if suffix in {".html", ".htm"}:
            raw = re.sub(r"<(script|style)[^>]*>.*?</\1>", " ", raw, flags=re.S | re.I)
            raw = re.sub(
                r"<h([1-6])\b[^>]*>", lambda m: f" {'#' * int(m.group(1))} ", raw, flags=re.I
            )
            raw = re.sub(r"<[^>]+>", " ", raw)
            raw = html.unescape(raw)
    raw = raw.replace("ﬁ", "fi").replace("ﬂ", "fl").replace("ﬀ", "ff")
    return re.sub(r"\s+", " ", raw)


@dataclass
class Block:
    start: int
    label: str
    severity: str | None
    text: str
    own: str = ""  # text up to the next anchor only (no look-ahead extension)
    lead: bool = False


@dataclass
class Anchor:
    start: int
    end: int
    label: str
    severity: str | None
    stated: bool


STEP_WINDOW = 1500


def _with_numbered_headings(text: str, anchors: list[Anchor]) -> list[Anchor]:
    """Add ``N. Severity:`` headings that continue the report's own numbering.

    A candidate must restart at 1 or follow the last accepted number. It is a
    repro step instead when it sits inside a plain numbered list of the current
    body: the plain item before it is ``N-1`` and a plain ``N+1`` follows it
    before the next candidate."""
    candidates = list(NUMBERED_SEVERITY.finditer(text))
    starts = [a.start for a in anchors]
    out = list(anchors)
    last = 0
    for i, m in enumerate(candidates):
        n = int(m.group(1))
        if n != 1 and n != last + 1:
            continue
        k = bisect.bisect_left(starts, m.start())
        body_from = max(m.start() - STEP_WINDOW, starts[k - 1] if k else 0)
        before = [
            p for p in PLAIN_ITEM.finditer(text, body_from, m.start())
            if not NUMBERED_SEVERITY.match(text, p.start())
        ]
        if before and int(before[-1].group(1)) == n - 1:
            stop = candidates[i + 1].start() if i + 1 < len(candidates) else len(text)
            stop = min(stop, m.end() + STEP_WINDOW)
            after = next(
                (
                    p for p in PLAIN_ITEM.finditer(text, m.end(), stop)
                    if not NUMBERED_SEVERITY.match(text, p.start())
                ),
                None,
            )
            if after and int(after.group(1)) == n + 1:
                continue
        head = NUMBERED_HEAD_END.match(text, m.end())
        out.append(
            Anchor(
                m.start(),
                head.end() if head else m.end(),
                f"N{n}",
                severity_at(text, m.end()),
                True,
            )
        )
        bisect.insort(starts, m.start())
        last = n
    out.sort(key=lambda a: a.start)
    return out


def _merge_adjacent(text: str, anchors: list[Anchor]) -> list[Anchor]:
    """One heading carrying two anchors (``1. High: H-1 — ...``) is one finding:
    keep the finding id as the label and the stated severity over the letter."""
    out: list[Anchor] = []
    for a in anchors:
        prev = out[-1] if out else None
        if prev and a.start - prev.end <= 16 and GLUE.fullmatch(text, prev.end, a.start):
            label = a.label if FINDING_ID.fullmatch(a.label) else prev.label
            sev = prev.severity if prev.stated or not a.stated else a.severity
            out[-1] = Anchor(prev.start, a.end, label, sev, prev.stated or a.stated)
            continue
        out.append(a)
    return out


def _section_end(text: str, start: int, end: int) -> int:
    """A finding under a markdown/HTML heading ends at the next heading of a
    higher level, or of the same level when that one names a non-finding
    section (``## Unproven leads`` after ``## F-16 — Low``); same-level
    subsections like ``### Impact`` stay inside it."""
    opened = OPEN_HEADING.search(text, max(0, start - 12), start)
    if not opened:
        return end
    depth = len(opened.group(1))
    for m in HEADING_MARK.finditer(text, start, end):
        level_ = len(m.group(1))
        if level_ < depth or (level_ == depth and NON_FINDING_SECTION.match(text, m.end())):
            return m.start()
    return end


def headed_sections(text: str, heading: re.Pattern) -> list[tuple[int, int]]:
    """Spans of the headed sections ``heading`` matches, each up to the next
    heading of the same or a higher level."""
    out = []
    for m in heading.finditer(text):
        depth, end = len(m.group(1)), len(text)
        for h in HEADING_MARK.finditer(text, m.end()):
            if len(h.group(1)) <= depth:
                end = h.start()
                break
        out.append((m.start(), end))
    return out


WORD = re.compile(r"[A-Za-z0-9_]+")
SENTENCE_BREAK = re.compile(r"[.!?;](?:\s|$)")
UNORDERED_SPAN = 6


def _unordered_offsets(phrase: str, text: str) -> list[int]:
    """Offsets where every word of ``phrase`` occurs, in any order, within
    ``UNORDERED_SPAN`` consecutive words of one sentence."""
    want = {w.lower() for w in WORD.findall(phrase)}
    words = [(m.group(0).lower(), m.start(), m.end()) for m in WORD.finditer(text)]
    out = []
    for i, (w, start, _) in enumerate(words):
        if w not in want:
            continue
        seen = set()
        for j in range(i, min(len(words), i + UNORDERED_SPAN)):
            if j > i and SENTENCE_BREAK.search(text, words[j - 1][2], words[j][1]):
                break
            seen.add(words[j][0])
            if want <= seen:
                out.append(start)
                break
    return out


def mechanism_offsets(vector: dict, text: str) -> list[int]:
    """Sorted offsets of the vector's mechanism in ``text``: each
    ``mechanism_any`` phrase verbatim, and each ``mechanism_unordered`` phrase
    (official finding wording only) with its words in any order."""
    low = text.lower()
    out = []
    for needle in vector["mechanism_any"]:
        n = needle.lower()
        at = low.find(n)
        while at != -1:
            out.append(at)
            at = low.find(n, at + 1)
    for phrase in vector.get("mechanism_unordered", []):
        out += _unordered_offsets(phrase, text)
    return sorted(out)


def near_match(vector: dict, text: str, need_file: bool = True, near: int = 500) -> int | None:
    """Offset of a mechanism phrase within ``near`` characters of one of the
    vector's functions named as an identifier (``withdraw``, not
    ``maxWithdraw``), in text that names the file; None if there is none."""
    low = text.lower()
    if need_file and vector["file"].lower() not in low:
        return None
    fns = [
        m.start()
        for f in vector.get("functions", [])
        for m in re.finditer(rf"(?<![A-Za-z0-9_]){re.escape(f)}(?![A-Za-z0-9_])", text, re.I)
    ]
    hits = mechanism_offsets(vector, text)
    return next((at for at in hits if any(abs(at - f) <= near for f in fns)), None)


def unreported_mentions(vector: dict, text: str, blocks: list[Block]) -> list[str]:
    """Excerpts where report text outside every finding and lead (areas
    reviewed, rejected claims, dropped leads, summaries) discusses the vector:
    noticed, not reported."""
    covered = sorted((b.start, b.start + len(b.own)) for b in blocks)
    gaps, pos = [], 0
    for start, end in covered:
        if start > pos:
            gaps.append((pos, start))
        pos = max(pos, end)
    gaps.append((pos, len(text)))
    out = []
    for start, end in gaps:
        at = near_match(vector, text[start:end], need_file=False, near=LEAD_NEAR)
        if at is not None:
            out.append(text[start + max(0, at - 160) : start + at + 200])
    return out


def split_blocks(text: str) -> list[Block]:
    """Cut the report into finding-sized blocks.

    Anchors are finding ids (``H-01``, ``C-1``) — which carry their own
    severity — and numbered ``N. src/...`` items, which inherit the severity of
    the nearest preceding uppercase section header (``LOW``, ``INFORMATIONAL``).
    """
    sections = [(m.start(), m.group(1).lower()) for m in SECTION.finditer(text)]

    def section_at(pos: int) -> str | None:
        current = None
        for start, sev in sections:
            if start > pos:
                break
            current = sev
        return current

    anchors: list[Anchor] = []
    for m in FINDING_ID.finditer(text):
        if is_heading(text, m.start(), m.end()):
            label = f"{m.group(1)}-{int(m.group(2))}"
            anchors.append(Anchor(m.start(), m.end(), label, LETTER[m.group(1)], False))
    for m in NUMBERED_ITEM.finditer(text):
        sev = section_at(m.start())
        anchors.append(Anchor(m.start(), m.end(), f"#{m.group(1)}", sev, False))
    for m in FINDING_WORD.finditer(text):
        if not is_heading(text, m.start(), m.end()):
            continue
        sev = severity_after(SEVERITY_LINE, text, m.end(), m.end() + 400) or severity_after(
            PAREN_SEVERITY, text, m.end(), m.end() + 250
        )
        level_ = sev or section_at(m.start())
        anchors.append(Anchor(m.start(), m.end(), f"F{m.group(1)}", level_, bool(sev)))
    f_labels: set[str] = set()
    for m in F_LABEL.finditer(text):
        label = f"F{int(m.group(1))}"
        compact = COMPACT_ENTRY.match(text, m.end())
        heading = is_heading(text, m.start(), m.end())
        if compact and (
            label in f_labels or REF_BEFORE.search(text, max(0, m.start() - 24), m.start())
        ):
            continue
        if compact:
            sev = (severity_at(text, compact.start(1)) if compact.group(1) else None) or (
                severity_after(SEVERITY_LINE, text, m.end(), m.end() + 400) if heading else None
            )
        elif heading:
            sev = (
                heading_severity(text, m.end())
                or severity_after(SEVERITY_LINE, text, m.end(), m.end() + 400)
                or severity_after(SEVERITY_WORD, text, m.end(), m.end() + 200)
            )
        else:
            continue
        f_labels.add(label)
        stated = bool(sev)
        sev = sev or section_severity(text, m.start())
        anchors.append(Anchor(m.start(), m.end(), label, sev, stated))
    anchors.sort(key=lambda a: a.start)
    anchors = _merge_adjacent(text, _with_numbered_headings(text, anchors))
    blocks = []
    for i, a in enumerate(anchors):
        start, label, sev = a.start, a.label, a.severity
        next_anchor = anchors[i + 1].start if i + 1 < len(anchors) else len(text)
        stop = STOP_HEADING.search(text, start + 40, next_anchor)
        end = _section_end(text, start, stop.start() if stop else next_anchor)
        own = text[start:end]
        if end == next_anchor:
            # Table-cell-sized blocks read a little past the next anchor.
            end = max(end, min(len(text), start + 160))
        blocks.append(Block(start, label, sev, text[start:end], own))
    for start, end in headed_sections(text, LEAD_SECTION):
        blocks.append(Block(start, "lead", None, text[start:end], text[start:end], lead=True))
    return blocks


# --------------------------------------------------------------------------
# Grading
# --------------------------------------------------------------------------


@dataclass
class VectorResult:
    id: str
    title: str
    verdict: str  # HIT | BELOW_SEVERITY | MISS
    detected: bool = False
    reported_severity: str | None = None
    finding_label: str | None = None
    function_named: bool = False
    proofs: list[str] = field(default_factory=list)
    proof_status: str = "n/a"
    excerpt: str = ""
    status: str = ""  # verdict, or for a MISS: NOTICED_DROPPED / JUDGED_SOUND (see funnel)
    noticed_in: list[str] = field(default_factory=list)


def _contains_any(text: str, needles: list[str]) -> bool:
    low = text.lower()
    return any(n.lower() in low for n in needles)


def match_text(b: Block) -> str:
    """A finding's own text; the look-ahead only for table-cell-sized blocks, so a
    neighbouring finding's content is never credited to (or at the severity of)
    the one before it."""
    return b.own if len(b.own) >= 60 else b.text


def _excerpt(b: Block, vector: dict) -> str:
    """Finding title plus the sentence that matched the mechanism."""
    body = match_text(b)
    hits = mechanism_offsets(vector, body)
    head = body[:160]
    if not hits:
        return head
    at = hits[0]
    if at < 160:
        return body[:400]
    return f"{head} … {body[max(0, at - 160) : at + 200]}"


def _lead_item(body: str, at: int) -> tuple[int, int]:
    """Bounds of the one lead around offset ``at``: between list markers when the
    section has them, else from the start of its sentence, up to 400 chars."""
    starts = [m.start() for m in LEAD_ITEM.finditer(body, max(0, at - 400), at + 400)]
    before = [s for s in starts if s <= at]
    after = [s for s in starts if s > at]
    if before:
        start = before[-1]
    else:
        sentences = [m.end() for m in SENTENCE_START_AT.finditer(body, max(0, at - 400), at)]
        start = sentences[-1] if sentences else max(0, at - 400)
    return start, min(after[0] if after else len(body), at + 400)


def _lead_match(vector: dict, body: str) -> tuple[int, str | None] | None:
    """The first lead that names the vector (its file, or one of its functions
    not qualified by another contract, near the mechanism) and is not marked
    refuted; with the severity stated in that lead."""
    file = vector["file"].lower()
    fns = [
        m.start()
        for f in vector.get("functions", [])
        for m in re.finditer(
            rf"(?:([A-Za-z_]\w*)\.)?(?<![A-Za-z0-9_]){re.escape(f)}(?![A-Za-z0-9_])", body, re.I
        )
        if m.group(1) is None or m.group(1).lower() == file
    ]
    for at in mechanism_offsets(vector, body):
        start, end = _lead_item(body, at)
        item = body[start:end].lower()
        if file not in item and not any(abs(at - f) <= LEAD_NEAR for f in fns):
            continue
        if LEAD_REJECTED.search(item):
            continue
        stated = STATED_NEAR.search(body, at, end) or next(
            reversed(list(STATED_NEAR.finditer(body, start, at))), None
        )
        return at, severity_at(body, stated.end()) if stated else None
    return None


ROOT_CAUSE = re.compile(r"\broot cause\b", re.I)
TITLE_CHARS = 200


@dataclass
class Candidate:
    block: Block
    finding: bool
    severity: str | None
    function_named: bool
    at: int
    excerpt: str
    key: tuple
    title_at: int | None
    cause_at: int | None

    def order(self) -> tuple:
        """How well this block reports the vector, for picking among its blocks."""
        rank = SEVERITY_RANK.get(self.severity or "", -1)
        return (self.finding, rank, self.function_named, -self.at)


def candidates(vector: dict, blocks: list[Block]) -> list[Candidate]:
    """Blocks that report ``vector``, best first."""
    out = []
    for b in blocks:
        body = match_text(b)
        if b.lead:
            lead = _lead_match(vector, body)
            if lead is None:
                continue
            at, sev = lead
            fn = True
            excerpt = f"{body[:40]} … {body[max(0, at - 160) : at + 240]}"
            start = _lead_item(body, at)[0]
            key = ("lead", b.start, start)
            hits = [at - start]
            body = body[start:]
        else:
            if vector["file"].lower() not in body.lower():
                continue
            hits = mechanism_offsets(vector, body)
            if not hits:
                continue
            fn = _contains_any(body, vector.get("functions", []))
            if vector.get("require_function") and not fn:
                continue
            sev = b.severity
            excerpt = _excerpt(b, vector)
            at = hits[0]
            key = ("finding", b.label)
        cause = ROOT_CAUSE.search(body)
        title_at = hits[0] if hits[0] < TITLE_CHARS else None
        cause_at = next(
            (h - cause.end() for h in hits if cause and cause.start() <= h <= cause.end() + 400),
            None,
        )
        out.append(Candidate(b, not b.lead, sev, fn, at, excerpt, key, title_at, cause_at))
    return sorted(out, key=Candidate.order, reverse=True)


def _result(vector: dict, ranked: list[Candidate]) -> VectorResult:
    if not ranked:
        return VectorResult(vector["id"], vector["title"], "MISS")
    best = ranked[0]
    need = SEVERITY_RANK[vector["min_severity"]]
    rank = SEVERITY_RANK.get(best.severity or "", -1)
    proofs = sorted({p for c in ranked for p in PROOF_FILE.findall(c.block.text)})
    return VectorResult(
        id=vector["id"],
        title=vector["title"],
        verdict="HIT" if rank >= need else "BELOW_SEVERITY",
        detected=True,
        reported_severity=best.severity,
        finding_label=best.block.label,
        function_named=best.function_named,
        proofs=proofs if best.finding else [],
        excerpt=best.excerpt,
    )


def grade_vector(vector: dict, blocks: list[Block]) -> VectorResult:
    """A finding block naming file + mechanism (+ function) grades HIT at
    ``min_severity`` or above; among equals, the one naming the mechanism
    earliest (in its title) is credited. An unproven lead counts only when no
    finding matches, at the severity stated in it; leads cite lines rather
    than files, so a function of the file near the mechanism stands in."""
    return _result(vector, candidates(vector, blocks))


def grade_all(vectors: list[dict], blocks: list[Block]) -> list[VectorResult]:
    """Grade every vector with one finding (or lead) crediting at most one.

    A finding several vectors would take goes to the vector it reports best:
    mechanism in its title or root cause, then a function named, then
    severity at the vector's minimum, then the earliest mention in the title,
    then the earliest in the root cause, and answer-key order last. The others fall
    back to their next block, or to MISS."""
    ranked = [candidates(v, blocks) for v in vectors]
    pos = [0] * len(vectors)

    def fit(i: int) -> tuple:
        c = ranked[i][pos[i]]
        meets = SEVERITY_RANK.get(c.severity or "", -1) >= SEVERITY_RANK[vectors[i]["min_severity"]]
        inf = float("inf")
        return (
            c.title_at is not None or c.cause_at is not None,
            c.function_named,
            meets,
            -(inf if c.title_at is None else c.title_at),
            -(inf if c.cause_at is None else c.cause_at),
            -i,
        )

    while True:
        claims: dict[tuple, list[int]] = {}
        for i in range(len(vectors)):
            if pos[i] < len(ranked[i]):
                claims.setdefault(ranked[i][pos[i]].key, []).append(i)
        contested = [ids for ids in claims.values() if len(ids) > 1]
        if not contested:
            break
        for ids in contested:
            winner = max(ids, key=fit)
            for i in ids:
                if i != winner:
                    pos[i] += 1
    taken = {ranked[i][pos[i]].key for i in range(len(vectors)) if pos[i] < len(ranked[i])}
    out = []
    for i, v in enumerate(vectors):
        rest = ranked[i][pos[i] :]
        mine = rest[:1] + [c for c in rest[1:] if c.key not in taken]
        result = _result(v, mine)
        result.detected = result.detected or any(
            not b.lead and near_match(v, match_text(b), need_file=False) is not None
            for b in blocks
        )
        out.append(result)
    return out


def forge_suites(path: Path | None) -> dict[str, str]:
    """Map proof contract/file stem -> PASS/FAIL from a `forge test` transcript."""
    if path is None:
        return {}
    out: dict[str, str] = {}
    text = path.read_text(encoding="utf-8", errors="replace")
    for m in re.finditer(
        r"Ran \d+ tests? for [^\s]*?([A-Za-z0-9_]+)\.sol:[A-Za-z0-9_]+.*?Suite result: (ok|FAILED)",
        text,
        flags=re.S,
    ):
        out[m.group(1)] = "PASS" if m.group(2) == "ok" else "FAIL"
    return out


def unmatched_serious(
    blocks: list[Block],
    vectors: list[dict],
    results: list[VectorResult],
    levels: frozenset[str] = frozenset({"critical", "high"}),
) -> list[str]:
    matched_labels = {r.finding_label for r in results if r.finding_label}
    seen, out = set(), []
    for b in blocks:
        if b.severity not in levels or b.label.startswith("#"):
            continue
        if b.label in matched_labels or b.label in seen:
            continue
        seen.add(b.label)
        out.append(f"{b.label}: {(b.own or b.text)[:160]}")
    return out


def leak_scan(
    paths: list[Path], markers: list[str], count=lambda text, marker: text.count(marker)
) -> dict[str, dict[str, int]]:
    """Count leak markers per marker across event logs and seat transcripts.

    ``paths`` may be files or directories (scanned recursively). Returns
    ``{marker: {file: count}}`` for every marker seen.
    """
    found: dict[str, dict[str, int]] = {}
    files: list[Path] = []
    for p in paths:
        files += [f for f in p.rglob("*") if f.is_file()] if p.is_dir() else [p]
    for f in files:
        if f.stat().st_size > 50_000_000:
            continue
        text = f.read_text(encoding="utf-8", errors="replace")
        for m in markers:
            n = count(text, m)
            if n:
                found.setdefault(m, {})[str(f)] = n
    return found


PRECEDENT_REF = re.compile(
    r"src/test/\d{4}-\d{2}/[\w.-]+?_exp\.sol|defi_hacklabs:[\w.-]+"
    r"|\[audit-mcp\] precedents withheld[^\n]*"
)


def precedent_leaks(paths: list[Path], terms: list[str]) -> dict[str, dict[str, int]]:
    """Withheld precedents that reached the run: corpus references in seat traffic
    and the precedent ids the bridge logged as returned. ``{term: {file: count}}``."""

    def refs_naming(text: str, term: str) -> int:
        return sum(bool(mentions(ref, [term])) for ref in PRECEDENT_REF.findall(text))

    return leak_scan(paths, terms, refs_naming)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("incident", type=Path)
    ap.add_argument("report", type=Path)
    ap.add_argument("--forge", type=Path, help="independent `forge test` transcript")
    ap.add_argument("--events", type=Path, help="desk events.jsonl for the leak scan")
    ap.add_argument("--bridge-log", type=Path, help="bridge log for the withheld-precedent scan")
    ap.add_argument(
        "--transcripts",
        type=Path,
        nargs="*",
        default=[],
        help="seat transcript files/dirs to include in the leak scan",
    )
    ap.add_argument(
        "--run-dir",
        type=Path,
        help="run dir whose blind notes, room and ledger feed the noticed column",
    )
    ap.add_argument("--json", type=Path, help="write the scorecard as JSON here")
    args = ap.parse_args()

    incident = tomllib.loads(args.incident.read_text())
    vectors = incident["vectors"]
    text = report_text(args.report)
    blocks = split_blocks(text)
    results = grade_all(vectors, blocks)

    noticed, noticed_error = {}, None
    if args.run_dir:
        import funnel  # noqa: PLC0415 - imports this module

        try:
            noticed = funnel.collect_mentions(args.run_dir, vectors)
        except Exception as exc:  # noqa: BLE001 - the score must survive a bad run dir
            noticed_error = f"{type(exc).__name__}: {exc}"
    for r, v in zip(results, vectors, strict=True):
        stages = noticed.get(r.id, {})
        r.noticed_in = [m.source for ms in stages.values() for m in ms]
        r.noticed_in += ["report:unreported"] * bool(
            r.verdict == "MISS" and unreported_mentions(v, text, blocks)
        )
        unreported = "report:unreported" in r.noticed_in
        r.detected = funnel.detected(r.detected, stages) if args.run_dir else r.detected
        r.status = funnel.status(r.verdict, stages, unreported) if args.run_dir else r.verdict

    suites = forge_suites(args.forge)
    for r in results:
        if r.proofs and suites:
            states = [suites.get(p, "NOT_RUN") for p in r.proofs]
            r.proof_status = (
                "PASS"
                if "PASS" in states
                else ("FAIL" if "FAIL" in states else "NOT_RUN")
            )
        elif r.verdict != "MISS":
            r.proof_status = "none cited" if not r.proofs else "not re-run"

    extra = unmatched_serious(blocks, vectors, results)
    extra_medium = unmatched_serious(blocks, vectors, results, frozenset({"medium"}))
    scan_paths = ([args.events] if args.events else []) + [
        p for p in args.transcripts if p.exists()
    ]
    leaks = leak_scan(scan_paths, incident.get("blind", {}).get("leak_markers", []))
    withheld = incident.get("blind", {}).get("precedent_exclude", [])
    precedent_paths = scan_paths + (
        [args.bridge_log] if args.bridge_log and args.bridge_log.exists() else []
    )
    precedent_hits = precedent_leaks(precedent_paths, withheld)
    hits = sum(r.verdict == "HIT" for r in results)
    detected = sum(r.detected for r in results)

    print(f"# {incident['name']} — {args.report.name}")
    print(
        f"vectors HIT {hits}/{len(results)}  DETECTED {detected}/{len(results)}"
        f"  (blocks parsed: {len(blocks)})\n"
    )
    if noticed_error:
        print(f"noticed column n/a: {noticed_error}\n")
    elif args.run_dir:
        dropped = sum(r.status == "NOTICED_DROPPED" for r in results)
        sound = sum(r.status == "JUDGED_SOUND" for r in results)
        print(f"noticed but not reported: {dropped}; judged sound by agents: {sound}\n")
    print(
        "| vector | verdict | detected | reported | finding | fn named | proof | status "
        "| noticed in |"
    )
    print("|---|---|---|---|---|---|---|---|---|")
    for r in results:
        seen = ", ".join(r.noticed_in[:4]) + (" …" if len(r.noticed_in) > 4 else "")
        print(
            f"| {r.id} | {r.verdict} | {'yes' if r.detected else 'no'} | "
            f"{r.reported_severity or '-'} | {r.finding_label or '-'} | "
            f"{'yes' if r.function_named else 'no'} | {r.proof_status} | {r.status} | "
            f"{seen or ('-' if args.run_dir and not noticed_error else 'n/a')} |"
        )
    for r in results:
        if r.excerpt:
            print(f"\n{r.id} excerpt (human: confirm mechanism) — {r.excerpt}")
    print(
        "\nCritical/High not matching any vector (novel or false positive — human decides):"
    )
    for line in extra or ["(none)"]:
        print(f"- {line}")
    print(f"\nMedium not matching any vector: {len(extra_medium)}")
    for line in extra_medium:
        print(f"- {line}")
    if scan_paths:
        print(f"\nLeak scan ({len(scan_paths)} sources: events + seat transcripts):")
        if not leaks:
            print("- clean")
        for marker, where in leaks.items():
            total = sum(where.values())
            print(
                f"- {marker!r}: {total} hits in {len(where)} files, e.g. {next(iter(where))}"
            )
    if precedent_paths:
        print(
            f"\nWithheld precedents ({', '.join(withheld) or 'none listed'}) in bridge output "
            f"and seat traffic: {'LEAKED' if precedent_hits else 'clean'}"
        )
        for term, where in precedent_hits.items():
            print(
                f"- {term!r}: {sum(where.values())} hits in {len(where)} files, "
                f"e.g. {next(iter(where))}"
            )

    if args.json:
        args.json.write_text(
            json.dumps(
                {
                    "incident": incident["id"],
                    "report": str(args.report),
                    "hits": hits,
                    "detected": detected,
                    "vectors": [asdict(r) for r in results],
                    "unmatched_critical_high": extra,
                    "unmatched_medium": extra_medium,
                    "leaks": leaks,
                    "precedent_leaks": precedent_hits,
                    "noticed_error": noticed_error,
                },
                indent=2,
            )
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
