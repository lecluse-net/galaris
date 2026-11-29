"""Private, source-managed results of file analysis."""

from uuid import UUID

from sqlalchemy import func, select

from core.database import get_db

from .contracts import SourceMemoryDocument
from .models import MemoryItem
from .service import upsert_source_managed_item

MEDIA_ANALYSIS_SOURCE = "media_analysis"


async def read_media_analysis(agent_id: int, key: str) -> str | None:
    result = await get_db().scalar(select(MemoryItem.metadata_["result"].astext).where(
        MemoryItem.owner_agent_id == agent_id,
        MemoryItem.managed_source_kind == MEDIA_ANALYSIS_SOURCE,
        MemoryItem.managed_source_ref == key,
        MemoryItem.deleted_at.is_(None),
    ))
    return result


async def media_analysis_sources(item_id: UUID, agent_id: int) -> tuple[str, dict[str, str]] | None:
    metadata = await get_db().scalar(select(MemoryItem.metadata_).where(
        MemoryItem.id == item_id,
        MemoryItem.owner_agent_id == agent_id,
        MemoryItem.managed_source_kind == MEDIA_ANALYSIS_SOURCE,
        MemoryItem.deleted_at.is_(None),
    ))
    if metadata is None or not metadata.get("sources"):
        return None
    return str(metadata["runtime"]), dict(metadata["sources"])


async def record_media_analysis(document: SourceMemoryDocument) -> None:
    db = get_db()
    lock = int.from_bytes(bytes.fromhex(document.source_ref[:16]), "big", signed=True)
    await db.execute(select(func.pg_advisory_xact_lock(lock)))
    assert document.owner_agent_id is not None
    if await read_media_analysis(document.owner_agent_id, document.source_ref) is None:
        await upsert_source_managed_item(document)
    else:
        await db.commit()
