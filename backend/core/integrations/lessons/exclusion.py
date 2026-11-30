"""Terms that keep bench incidents out of the lessons corpus.

Only public incident fields are read. Ingest terms are protocol slugs and their
stems, matched as case-insensitive substrings so forks and aliases ("MetaMorpho",
"Silo") are caught too. Leak markers are generic ("sherlock", "hack-bench") and
only withhold lesson text at query time.
"""

from __future__ import annotations

import hashlib
import re
import tomllib
from pathlib import Path
from urllib.parse import urlparse

from core.integrations.lessons.c4_reports import Report
from mcp_bridge import precedent_filter

WORDING_FIELDS = ("title", "pattern", "preconditions", "check")
LESSON_TEXT_FIELDS = (*WORDING_FIELDS, "source_id")
CONTEST_HOSTS = {"code-423n4", "sherlock-audit", "cantina-xyz"}
_SUFFIX = re.compile(r"(finance|fi|protocol|network|labs|dao|org|xyz|io)$")
_DATE_PREFIX = re.compile(r"^\d{4}-\d{2}-")
_SEPARATORS = re.compile(r"[\s_.\-/]")


def _key(term: str) -> str:
    return re.sub(r"[^a-z0-9]", "", term.lower())


def _stem(term: str) -> str:
    key = _key(term)
    stem = _SUFFIX.sub("", key)
    return stem if len(stem) >= 4 else key


def incident_terms(incident: dict) -> list[str]:
    """Ingest terms of one incident: precedent slugs, the repo owner and name, and their stems."""
    slugs = list(incident.get("blind", {}).get("precedent_exclude", []))
    url = urlparse(incident.get("repo", ""))
    parts = [p for p in url.path.strip("/").removesuffix(".git").split("/") if p]
    if url.netloc == "github.com" and len(parts) >= 2:
        owner, name = parts[0], _DATE_PREFIX.sub("", parts[1])
        slugs += [name] if owner in CONTEST_HOSTS else [owner, name]
    terms = {_key(s) for s in slugs} | {_stem(s) for s in slugs}
    return sorted(t for t in terms if t)


def ingest_terms(incidents: list[dict]) -> list[str]:
    return sorted({t for incident in incidents for t in incident_terms(incident)})


def terms_sha256(incidents: list[dict]) -> str:
    return hashlib.sha256("\n".join(ingest_terms(incidents)).encode()).hexdigest()


def query_terms(incident: dict) -> list[str]:
    """What the bridge withholds from lessons during a run of this incident."""
    blind = incident.get("blind", {})
    return sorted(
        set(blind.get("precedent_exclude", []))
        | set(blind.get("leak_markers", []))
        | set(incident_terms(incident))
    )


def load_incidents(incidents_dir: Path) -> list[dict]:
    return [tomllib.loads(p.read_text()) for p in sorted(incidents_dir.glob("*.toml"))]


def names_term(text: str, terms: list[str]) -> list[str]:
    """Ingest terms ``text`` contains, ignoring case and separators."""
    low = text.lower()
    flat = _SEPARATORS.sub("", low)
    return [t for t in terms if t in low or t in flat]


def report_blocked(report: Report, body: str, terms: list[str]) -> list[str]:
    return names_term("\n".join([report.contest, report.url, report.sponsor, report.title, body]), terms)


def lesson_text(lesson: dict, fields: tuple[str, ...] = LESSON_TEXT_FIELDS) -> str:
    parts: list[str] = []
    for key in fields:
        value = lesson.get(key)
        parts += [str(v) for v in value] if isinstance(value, list) else [str(value or "")]
    return "\n".join(parts)


def lesson_blocked(lesson: dict, terms: list[str]) -> list[str]:
    return names_term(lesson_text(lesson), terms)


def names_source(lesson: dict, report: Report) -> list[str]:
    """Project, repo or contract names of the source report that the lesson repeats."""
    return precedent_filter.mentions(lesson_text(lesson, WORDING_FIELDS), report.header_terms)
