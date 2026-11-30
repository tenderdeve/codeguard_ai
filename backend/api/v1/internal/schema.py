from __future__ import annotations

from pydantic import BaseModel, ConfigDict, Field

from core.analysis.memory.schema import MemoryASTEntry
from core.models.scan import Scan


class ScanMemoryTarget(BaseModel):
    """Server-derived memory-ownership context used by pod memory callbacks.

    All fields are derived from the authenticated scan document — never from
    the pod request body — so a valid scan token can only address the memory
    belonging to that scan's org/project. ``org_id`` is the owning Org's
    ObjectId (persistent memory is org-scoped); it is ``None`` for scans whose
    ``runtime_data`` predates org resolution, in which case no memory matches.
    """

    model_config = ConfigDict(arbitrary_types_allowed=True)

    scan: Scan
    source_lookup_key: str
    org_id: str | None


class PrecedentMatchRequest(BaseModel):
    """Request body for the internal precedent-match endpoint.

    Sent by the MCP bridge's ``match_historical_exploits`` tool. ``code`` is the
    raw Solidity of an in-scope contract (comments are stripped server-side);
    ``min_score`` overrides the retrieval layer's default similarity floor.
    """

    code: str | None = None
    hypothesis: str | None = None
    top_k: int = 5
    min_score: float | None = None
    # Corpus ``external_id``s to leave out of the results.
    exclude_external_ids: list[str] = Field(default_factory=list)


class LessonMatchRequest(BaseModel):
    """Request body for the internal audit-lessons endpoint (``recall_lessons``)."""

    query: str
    top_k: int = Field(default=3, ge=1, le=20)
    min_score: float | None = None


class MemoryAutoUpdatePayload(BaseModel):
    """Strict allowlist of fields the pod may auto-apply to `ProjectMemory`.

    `extra="forbid"` ensures any unknown key (including identity/lifecycle
    fields like `user_id`, `status`, `version`, `pending_updates`) is rejected
    at the API boundary. Adding a new auto-applied category is a deliberate
    change to this model, not a silent pod decision.
    """

    model_config = ConfigDict(extra="forbid")

    ast_entries: list[MemoryASTEntry] | None = None

    def to_fields(self) -> dict:
        return self.model_dump(mode="json", exclude_none=True)
