"""Code4rena report markdown: front matter and High/Medium findings."""

from __future__ import annotations

import re
from dataclasses import dataclass, field

_FINDING = re.compile(r"^## \[\[(?P<id>[HM]-\d+)\] (?P<title>.+?)\]\((?P<url>[^)]*)\)\s*$", re.M)
_TOP_HEADING = re.compile(r"^# ", re.M)
_CAMEL = re.compile(r"`([A-Z][a-z0-9]+[A-Z]\w*)")


@dataclass(frozen=True)
class Finding:
    id: str
    title: str
    url: str
    body: str

    @property
    def severity(self) -> str:
        return "high" if self.id.startswith("H") else "medium"


@dataclass
class Report:
    contest: str
    url: str
    report_date: str
    sponsor: str = ""
    title: str = ""
    findings: list[Finding] = field(default_factory=list)

    @property
    def header_terms(self) -> list[str]:
        """Names of the audited project that a generic lesson must not repeat."""
        name = re.sub(r"^\d{4}-\d{2}-", "", self.contest)
        terms = {self.sponsor, self.title, name, self.contest}
        for finding in self.findings:
            terms |= set(_CAMEL.findall(finding.title))
        return sorted(t for t in terms if t)


def front_matter(md: str) -> dict[str, str]:
    if not md.startswith("---"):
        return {}
    end = md.find("\n---", 3)
    if end == -1:
        return {}
    out: dict[str, str] = {}
    for line in md[3:end].splitlines():
        key, sep, value = line.partition(":")
        if sep:
            out[key.strip()] = value.strip().strip('"')
    return out


def split_findings(md: str) -> list[Finding]:
    """Each High or Medium finding with its section body, in report order."""
    heads = list(_FINDING.finditer(md))
    findings = []
    for i, head in enumerate(heads):
        stop = heads[i + 1].start() if i + 1 < len(heads) else len(md)
        top = _TOP_HEADING.search(md, head.end(), stop)
        body = md[head.end() : top.start() if top else stop].strip()
        findings.append(Finding(head["id"], head["title"].strip(), head["url"], body))
    return findings


def parse_report(md: str, contest: str, url: str, report_date: str) -> Report:
    meta = front_matter(md)
    return Report(
        contest=contest,
        url=url,
        report_date=report_date,
        sponsor=meta.get("sponsor", ""),
        title=meta.get("title", ""),
        findings=split_findings(md),
    )
