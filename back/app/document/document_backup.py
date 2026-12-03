"""Protect resource pointers retained by the native Document archive."""

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession


async def archive_exists(session: AsyncSession) -> bool:
    return bool(await session.scalar(text(
        "SELECT to_regclass('galaris_migration.memory_document_split_manifest') IS NOT NULL"
    )))


async def archived_resources(session: AsyncSession, provider: str, resources: list[str]) -> set[str]:
    """Keep archived bytes reachable even after explicit forget or orphan cleanup."""
    if not resources or not await archive_exists(session):
        return set()
    return set(await session.scalars(text("""
        SELECT snapshot->>'resource_id' FROM galaris_migration.memory_document_split_rows
        WHERE snapshot->>'provider_code' = :provider AND snapshot->>'resource_id' = ANY(:resources)
    """), {"provider": provider, "resources": resources}))
