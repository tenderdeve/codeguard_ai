"""Which precedent-corpus hits a run withholds from the seats.

A withheld term is a protocol slug, corpus ``external_id`` or URL fragment
(``resupply``, ``2025-06-resupplyfi``). It matches case-insensitively at the
start of a word, ignoring single separators, so ``superrare`` also matches
``Super Rare`` and ``SuperRare_exp.sol``.
"""

from __future__ import annotations

import re
from collections.abc import Iterable
from functools import lru_cache
from typing import Any

IDENTITY_FIELDS = ("external_id", "hack_id", "name", "source_url", "source_id")
TEXT_FIELDS = (
    "one_liner",
    "summary",
    "root_cause",
    "attack_steps",
    "affected_invariants",
    "title",
    "pattern",
    "preconditions",
    "check",
)


@lru_cache(maxsize=256)
def _pattern(term: str) -> re.Pattern[str] | None:
    key = re.sub(r"[^a-z0-9]", "", term.lower())
    if not key:
        return None
    return re.compile(r"(?<![a-z0-9])" + r"[\W_]?".join(map(re.escape, key)), re.IGNORECASE)


def mentions(text: str, terms: Iterable[str]) -> list[str]:
    """The withheld terms that ``text`` names."""
    return [t for t in terms if (p := _pattern(t)) is not None and p.search(text)]


def _joined(match: dict[str, Any], fields: tuple[str, ...]) -> str:
    parts: list[str] = []
    for field in fields:
        value = match.get(field)
        if isinstance(value, list):
            parts += [str(v) for v in value]
        elif value:
            parts.append(str(value))
    return "\n".join(parts)


def withheld_by(match: dict[str, Any], terms: Iterable[str]) -> str | None:
    """``"metadata"`` or ``"text"`` when a corpus hit names a withheld term, else None."""
    terms = list(terms)
    if mentions(_joined(match, IDENTITY_FIELDS), terms):
        return "metadata"
    if mentions(_joined(match, TEXT_FIELDS), terms):
        return "text"
    return None
