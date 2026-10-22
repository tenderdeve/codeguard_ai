"""Repository layer for :class:`~core.models.hack_incident.HackIncident`.

All access to the ``hack_incidents`` collection goes through
:class:`HackIncidentRepository`. The ingestion job (#9) and Historical
Exploit agent read and write incidents exclusively through these
classmethods so source isolation, logging, and error wrapping stay
consistent across callers.

Every method is ``@staticmethod`` and ``async``. The compound key is
``(source, external_id)`` — the same incident reported by multiple
sources lives as distinct rows, each scoped to its upstream feed.
"""

from core.models.hack_incident import HackIncident
from core.utils.errors import DatabaseError
from core.utils.logger import logger


class HackIncidentRepository:
    """Pure repository (no state) over the ``hack_incidents`` collection.

    All methods are ``@staticmethod`` and ``async``. The class is a pure
    namespace, mirroring the pattern used by
    :class:`core.db.repositories.scan.ScanRepository`.
    """

    @staticmethod
    async def find_by_source_and_external_id(source: str, external_id: str) -> HackIncident | None:
        """Return the unique incident for ``(source, external_id)``.

        Args:
            source: Source slug (e.g. ``"defi_hacklabs"``).
            external_id: Source-namespaced incident id.

        Returns:
            The :class:`HackIncident` or ``None`` if no row matches.
        """
        try:
            return await HackIncident.find_one(
                HackIncident.source == source,
                HackIncident.external_id == external_id,
            )
        except Exception as exc:  # noqa: BLE001 — wrap for callers
            logger.exception(
                "Failed to fetch HackIncident (source=%s, external_id=%s): %s",
                source,
                external_id,
                exc,
            )
            raise DatabaseError("Failed to fetch HackIncident") from exc

    @staticmethod
    async def upsert_by_source_and_external_id(hack: HackIncident) -> HackIncident:
        """Insert ``hack`` or replace the existing row with the same key.

        The compound key is ``(source, external_id)``. If a document
        with that key already exists, it is deleted and ``hack`` is
        inserted in its place so the new payload (including any
        re-canonicalized / re-embedded fields) fully supersedes the old
        one. Otherwise ``hack`` is inserted as a new document.

        Implemented as ``find_one -> delete -> insert`` rather than a
        partial update so a schema change in the payload never leaves a
        stale field behind.

        Args:
            hack: Fully populated :class:`HackIncident` to persist.

        Returns:
            The persisted :class:`HackIncident` (the same object with
            its database id populated).

        Raises:
            DatabaseError: If the underlying insert fails.
        """
        try:
            existing = await HackIncident.find_one(
                HackIncident.source == hack.source,
                HackIncident.external_id == hack.external_id,
            )
            if existing is not None:
                logger.info(
                    "Replacing existing HackIncident (source=%s, external_id=%s)",
                    hack.source,
                    hack.external_id,
                )
                await existing.delete()
            else:
                logger.info(
                    "Inserting new HackIncident (source=%s, external_id=%s)",
                    hack.source,
                    hack.external_id,
                )
            return await hack.insert()
        except Exception as exc:  # noqa: BLE001 — wrap for callers
            logger.exception(
                "Failed to upsert HackIncident (source=%s, external_id=%s): %s",
                hack.source,
                hack.external_id,
                exc,
            )
            raise DatabaseError("Failed to upsert HackIncident") from exc
