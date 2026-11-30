"""Embed, dedupe and upsert lessons into the ``audit_lessons_vectors`` collection."""

from __future__ import annotations

import math
import uuid

LESSONS_COLLECTION = "audit_lessons_vectors"
DUPLICATE_COSINE = 0.90


def embedding_text(lesson: dict) -> str:
    return "\n".join([lesson["title"], lesson["pattern"], *lesson.get("preconditions", [])])


def cosine(a: list[float], b: list[float]) -> float:
    dot = sum(x * y for x, y in zip(a, b, strict=True))
    norm = math.sqrt(sum(x * x for x in a)) * math.sqrt(sum(y * y for y in b))
    return dot / norm if norm else 0.0


def duplicate_of(vector: list[float], kept: list[tuple[str, list[float]]]) -> str | None:
    """Source id of the first kept lesson at or above the duplicate threshold."""
    for kept_id, kept_vector in kept:
        if cosine(vector, kept_vector) >= DUPLICATE_COSINE:
            return kept_id
    return None


def point_id(source_id: str) -> str:
    return str(uuid.uuid5(uuid.NAMESPACE_URL, source_id))


async def embed_lessons(lessons: list[dict]) -> list[list[float]]:
    from core.integrations.exploit_sources.embedder import embed_batch

    return await embed_batch([embedding_text(lesson) for lesson in lessons])


async def replace_lessons(lessons: list[dict], vectors: list[list[float]]) -> None:
    """Recreate the collection holding exactly ``lessons``."""
    from core.integrations.exploit_sources.vector_store.base import VectorPoint
    from core.integrations.exploit_sources.vector_store.qdrant import (
        SUMMARY_VECTOR_NAME,
        QdrantVectorStore,
    )

    store = QdrantVectorStore()
    try:
        await store.drop_collection(LESSONS_COLLECTION)
        await store.ensure_collection(LESSONS_COLLECTION)
        await store.upsert(
            LESSONS_COLLECTION,
            [
                VectorPoint(id=point_id(lesson["source_id"]), vectors={SUMMARY_VECTOR_NAME: vec}, payload=lesson)
                for lesson, vec in zip(lessons, vectors, strict=True)
            ],
        )
    finally:
        await store.close()
