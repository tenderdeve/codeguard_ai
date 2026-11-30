"""Terms that keep bench incidents out of the lessons corpus.

Only public incident fields are read. Leak markers are generic ("sherlock",
"hack-bench") and are applied to lesson text at query time, never to sources at
ingest.
"""

from __future__ import annotations

import tomllib
from pathlib import Path
from urllib.parse import urlparse

from core.integrations.lessons.c4_reports import Report
from mcp_bridge import precedent_filter

WORDING_FIELDS = ("title", "pattern", "preconditions", "check")
LESSON_TEXT_FIELDS = (*WORDING_FIELDS, "source_id")


def _repo_terms(repo: str) -> list[str]:
    url = urlparse(repo)
    if url.netloc != "github.com":
        return []
    parts = [p for p in url.path.strip("/").removesuffix(".git").split("/") if p]
    if len(parts) < 2:
        return []
    return [f"{parts[0]}/{parts[1]}", parts[1]]


def incident_terms(incident: dict) -> list[str]:
    """Ingest terms of one incident: id, name, repo, protocol and precedent slugs."""
    blind = incident.get("blind", {})
    terms = [incident.get("id", ""), incident.get("name", ""), incident.get("task", {}).get("protocol", "")]
    terms += _repo_terms(incident.get("repo", ""))
    terms += blind.get("precedent_exclude", [])
    return sorted({t for t in terms if t})


def query_terms(incident: dict) -> list[str]:
    """What the bridge withholds from lessons during a run of this incident."""
    blind = incident.get("blind", {})
    return sorted(set(blind.get("precedent_exclude", [])) | set(blind.get("leak_markers", [])))


def load_incidents(incidents_dir: Path) -> list[dict]:
    return [tomllib.loads(p.read_text()) for p in sorted(incidents_dir.glob("*.toml"))]


def ingest_terms(incidents: list[dict]) -> list[str]:
    return sorted({t for incident in incidents for t in incident_terms(incident)})


def report_blocked(report: Report, body: str, terms: list[str]) -> list[str]:
    """Ingest terms the report's identity or text names."""
    text = "\n".join([report.contest, report.url, report.sponsor, report.title, body])
    return precedent_filter.mentions(text, terms)


def lesson_text(lesson: dict, fields: tuple[str, ...] = LESSON_TEXT_FIELDS) -> str:
    parts: list[str] = []
    for key in fields:
        value = lesson.get(key)
        parts += [str(v) for v in value] if isinstance(value, list) else [str(value or "")]
    return "\n".join(parts)


def lesson_blocked(lesson: dict, terms: list[str]) -> list[str]:
    return precedent_filter.mentions(lesson_text(lesson), terms)


def names_source(lesson: dict, report: Report) -> list[str]:
    """Project, repo or contract names of the source report that the lesson repeats."""
    return precedent_filter.mentions(lesson_text(lesson, WORDING_FIELDS), report.header_terms)
