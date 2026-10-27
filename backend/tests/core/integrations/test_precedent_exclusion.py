"""Precedent retrieval withholds excluded incidents without losing top_k."""

from __future__ import annotations

from types import SimpleNamespace

import pytest

from core.integrations.exploit_sources import precedent_retrieval as pr


class _FakeStore:
    def __init__(self, ids: list[str]):
        self.ids = ids
        self.limits: list[int] = []

    async def search(self, _collection, _vector_name, _query, limit=10, _filter=None):
        self.limits.append(limit)
        return [
            SimpleNamespace(id=i, score=0.9 - n * 0.01, payload={"external_id": i, "name": i})
            for n, i in enumerate(self.ids[:limit])
        ]


@pytest.fixture
def store(monkeypatch):
    fake = _FakeStore(["2025-06-resupplyfi", "a", "b", "c", "d", "e"])
    monkeypatch.setattr(pr, "_get_store", lambda: fake)
    monkeypatch.setattr(pr.config.integrations, "PRECEDENT_RAG_ENABLED", True, raising=False)

    async def fake_embed(_text):
        return [0.1, 0.2]

    monkeypatch.setattr(pr, "embed", fake_embed)

    async def passthrough(hit):
        return {"external_id": hit.payload["external_id"], "score": hit.score}

    monkeypatch.setattr(pr, "_hydrate_match", passthrough)
    return fake


@pytest.mark.asyncio
@pytest.mark.usefixtures("store")
async def test_hypothesis_without_exclusion_returns_target():
    out = await pr.retrieve_precedents_for_hypothesis("oracle manipulation", top_k=3, min_score=0)
    assert [m["external_id"] for m in out] == ["2025-06-resupplyfi", "a", "b"]


@pytest.mark.asyncio
async def test_hypothesis_exclusion_drops_target_and_keeps_top_k(store):
    out = await pr.retrieve_precedents_for_hypothesis(
        "oracle manipulation", top_k=3, min_score=0, exclude_external_ids=["2025-06-resupplyfi"]
    )
    assert [m["external_id"] for m in out] == ["a", "b", "c"]
    assert store.limits[-1] == 4  # over-fetched by the number withheld


@pytest.mark.asyncio
@pytest.mark.usefixtures("store")
async def test_code_path_exclusion():
    out = await pr.retrieve_precedents_for_code(
        "contract X { function f() external {} }",
        top_k=2,
        min_score=0,
        exclude_external_ids=["2025-06-resupplyfi"],
    )
    assert [m["external_id"] for m in out] == ["a", "b"]
