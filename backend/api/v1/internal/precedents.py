"""Internal precedent-match endpoint for the MCP audit bridge.

Mounted on the ``/internal`` sub-app at ``/internal/precedents/match``. The MCP
bridge (``backend/mcp_bridge/server.py``) — which is stdlib-only and owns no
Qdrant/embedding code — POSTs a contract's source here and gets back the most
similar historical DeFi exploits for the audit desk to use as leads.

Auth reuses the existing :func:`verify_claim_secret` dependency (the
``X-Claim-Secret`` header validated against ``config.app.CLAIM_SECRET``). The
bridge sends that secret as ``PRECEDENT_SERVICE_SECRET``; deployments set
``PRECEDENT_SERVICE_SECRET`` equal to the backend's ``CLAIM_SECRET``. Reusing
the already-validated claim-secret path is lower-risk than introducing a second
secret and auth dependency for one endpoint on the same internal sub-app.
"""

from typing import Annotated

from fastapi import APIRouter, Depends

from api.v1.internal.routes import verify_claim_secret
from api.v1.internal.schema import LessonMatchRequest, PrecedentMatchRequest
from core.integrations.exploit_sources.precedent_retrieval import (
    lessons_terms_sha256,
    retrieve_lessons,
    retrieve_precedents_for_code,
    retrieve_precedents_for_hypothesis,
)

router = APIRouter(prefix="/precedents", tags=["internal"])


@router.post("/match")
async def match_precedents(
    payload: PrecedentMatchRequest,
    _: Annotated[None, Depends(verify_claim_secret)],
) -> dict:
    """Return historical-exploit precedents resembling the submitted code.

    Thin wrapper over :func:`retrieve_precedents_for_code`, which never raises —
    an unavailable/empty corpus yields ``{"matches": []}`` so the bridge's tool
    degrades gracefully instead of erroring the audit.
    """
    # Prefer the bug-class path (hypothesis) — it matches on vulnerability
    # semantics rather than source syntax, so it stays useful when the target
    # contract shares no code with any historical PoC. Fall back to the raw-code
    # path when only code is given.
    if payload.hypothesis and payload.hypothesis.strip():
        matches = await retrieve_precedents_for_hypothesis(
            payload.hypothesis,
            top_k=payload.top_k,
            min_score=payload.min_score,
            exclude_external_ids=payload.exclude_external_ids,
        )
    else:
        matches = await retrieve_precedents_for_code(
            payload.code or "",
            top_k=payload.top_k,
            min_score=payload.min_score,
            exclude_external_ids=payload.exclude_external_ids,
        )
    return {"matches": matches}


@router.post("/lessons")
async def match_lessons(
    payload: LessonMatchRequest,
    _: Annotated[None, Depends(verify_claim_secret)],
) -> dict:
    """Return audit lessons resembling the property a seat is checking, and the
    incident term set the corpus was built against."""
    lessons = await retrieve_lessons(payload.query, top_k=payload.top_k)
    return {"lessons": lessons, "terms_sha256": await lessons_terms_sha256()}
