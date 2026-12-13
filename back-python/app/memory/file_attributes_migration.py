"""DbAdmin preparation of file attributes, URL integrity and usage foreign keys."""

from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import DbAdminAction, DbAdminFatalError, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet


def needs_reference_preparation(transitions: SchemaTransitionSet) -> bool:
    return any(change.target_definition is not None and (
        (change.table_name == "memory_urls" and change.object_name == "uq_memory_urls_node_url")
        or (change.table_name == "memory_items" and change.object_name == "fk_memory_items_primary_url")
        or (change.table_name == "memory_usages" and change.kind == "foreign_key")
    ) for change in transitions.definitions)


async def _urls_exist(session: AsyncSession) -> bool:
    return bool(await session.scalar(text("SELECT to_regclass('public.memory_urls') IS NOT NULL")))


async def _orphan_work_references(session: AsyncSession) -> tuple[str, str] | None:
    # This preparation can run before the Work domain's in-place rename.
    state = (await session.execute(text("""
        SELECT to_regclass('public.tasks') IS NOT NULL,
               to_regclass('public.work') IS NOT NULL,
               EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass('public.memory_usages')
                       AND attname = 'task_id' AND NOT attisdropped),
               EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass('public.memory_usages')
                       AND attname = 'work_id' AND NOT attisdropped)
    """))).one()
    legacy_table, work_table, legacy_column, work_column = state
    if not (legacy_column or work_column):
        return None
    if legacy_table == work_table or (legacy_column and work_column):
        raise DbAdminFatalError("Cannot identify a unique source for Memory Work references")
    column = "task_id" if legacy_column else "work_id"
    table = "tasks" if legacy_table else "work"
    orphans = (
        f"usage.{column} IS NOT NULL AND "
        f"NOT EXISTS (SELECT 1 FROM public.{table} AS target WHERE target.id = usage.{column})"
    )
    if not await session.scalar(text(f"SELECT EXISTS (SELECT 1 FROM public.memory_usages AS usage WHERE {orphans})")):
        return None
    return column, orphans


async def prepare_references(session: AsyncSession, _transitions: SchemaTransitionSet) -> None:
    if await session.scalar(text("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='galaris_migration' AND table_name='memory_usage_orphan_work_items' AND column_name='usage_id')")):
        await session.execute(text("ALTER TABLE galaris_migration.memory_usage_orphan_work_items RENAME COLUMN usage_id TO id"))
    # Keep historical work references for audit before making the live FK nullable.
    orphan_references = await _orphan_work_references(session)
    if orphan_references is not None:
        column, orphans = orphan_references
        await session.execute(text("CREATE SCHEMA IF NOT EXISTS galaris_migration"))
        await session.execute(text("CREATE TABLE IF NOT EXISTS galaris_migration.memory_usage_orphan_work_items (id uuid PRIMARY KEY, work_ref uuid NOT NULL)"))
        await session.execute(text(f"""
            INSERT INTO galaris_migration.memory_usage_orphan_work_items
            SELECT usage.id, usage.{column} FROM public.memory_usages AS usage
            WHERE {orphans} ON CONFLICT DO NOTHING
        """))
        await session.execute(text(f"UPDATE public.memory_usages AS usage SET {column}=NULL WHERE {orphans}"))
    if not await _urls_exist(session):
        return
    await session.execute(text("UPDATE memory_items SET primary_url=NULL WHERE length(btrim(primary_url))=0"))
    await session.execute(text("UPDATE file_catalog_entries SET memory_url_id=NULL WHERE memory_url_id IN (SELECT id FROM memory_urls WHERE length(btrim(url))=0)"))
    await session.execute(text("DELETE FROM memory_urls WHERE length(btrim(url))=0"))
    await session.execute(text("""
        WITH locations AS (SELECT id, first_value(id) OVER (
            PARTITION BY memory_node_id, url ORDER BY id) canonical FROM memory_urls)
        UPDATE file_catalog_entries entry SET memory_url_id=locations.canonical
        FROM locations WHERE entry.memory_url_id=locations.id AND locations.id<>locations.canonical
    """))
    await session.execute(text("""
        DELETE FROM memory_urls duplicate USING memory_urls canonical
        WHERE duplicate.memory_node_id=canonical.memory_node_id AND duplicate.url=canonical.url
          AND duplicate.id>canonical.id
    """))
    await session.execute(text("""
        INSERT INTO memory_urls (id, memory_node_id, url)
        SELECT gen_random_uuid(), node.id, node.primary_url FROM memory_items node
        WHERE node.primary_url IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM memory_urls WHERE memory_node_id=node.id AND url=node.primary_url)
    """))


async def references_prepared(session: AsyncSession, _transitions: SchemaTransitionSet) -> bool:
    if await session.scalar(text("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='galaris_migration' AND table_name='memory_usage_orphan_work_items' AND column_name='usage_id')")):
        return False
    if await _orphan_work_references(session) is not None:
        return False
    if not await _urls_exist(session):
        return True
    return not bool(await session.scalar(text("""
        SELECT EXISTS (SELECT 1 FROM memory_urls GROUP BY memory_node_id, url HAVING count(*)>1)
        OR EXISTS (SELECT 1 FROM memory_urls WHERE length(btrim(url))=0)
        OR EXISTS (SELECT 1 FROM memory_items node WHERE primary_url IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM memory_urls WHERE memory_node_id=node.id AND url=node.primary_url))
    """)))


def needs_file_attributes(transitions: SchemaTransitionSet) -> bool:
    return transitions.column_added("memory_items", "file_media_type") or transitions.column_added("memory_items", "file_size_bytes")


async def backfill_file_attributes(session: AsyncSession, _transitions: SchemaTransitionSet) -> None:
    await session.execute(text("""
        UPDATE memory_items SET
            file_media_type=coalesce(file_media_type, metadata->>'resource_media_type'),
            file_size_bytes=coalesce(file_size_bytes, CASE
                WHEN jsonb_typeof(metadata->'resource_size_bytes')='number'
                 AND (metadata->>'resource_size_bytes') ~ '^[0-9]{1,18}$'
                THEN (metadata->>'resource_size_bytes')::bigint END),
            metadata=metadata-'resource_media_type'-'resource_size_bytes'
        WHERE metadata ?| ARRAY['resource_media_type', 'resource_size_bytes']
    """))
    await session.execute(text("""
        UPDATE memory_items node SET
            file_media_type=coalesce(node.file_media_type, entry.descriptor->>'media_type'),
            file_size_bytes=coalesce(node.file_size_bytes, CASE
                WHEN jsonb_typeof(entry.descriptor->'size')='number'
                 AND (entry.descriptor->>'size') ~ '^[0-9]{1,18}$'
                THEN (entry.descriptor->>'size')::bigint END)
        FROM memory_urls location, file_catalog_entries entry
        WHERE node.id=location.memory_node_id AND entry.memory_url_id=location.id
          AND node.node_kind='file'
    """))


async def attributes_backfilled(session: AsyncSession, _transitions: SchemaTransitionSet) -> bool:
    return not bool(await session.scalar(text("""
        SELECT EXISTS (SELECT 1 FROM memory_items WHERE metadata ?| ARRAY['resource_media_type', 'resource_size_bytes'])
        OR EXISTS (SELECT 1 FROM memory_items node JOIN memory_urls location ON location.memory_node_id=node.id
            JOIN file_catalog_entries entry ON entry.memory_url_id=location.id WHERE node.node_kind='file'
            AND ((node.file_media_type IS NULL AND entry.descriptor->>'media_type' IS NOT NULL)
              OR (node.file_size_bytes IS NULL AND jsonb_typeof(entry.descriptor->'size')='number'
                  AND (entry.descriptor->>'size') ~ '^[0-9]{1,18}$')))
    """)))


def register_file_attributes(registry: DbAdminRegistry) -> None:
    registry.register_action(DbAdminAction(
        key="app.memory.reference_integrity", phase=DbAdminPhase.BEFORE_EXPAND,
        checksum="preserve-urls-and-orphan-work-audit-v3", predicate=needs_reference_preparation,
        compatible_checksums=frozenset({
            "preserve-urls-and-orphan-task-audit-v1",
            "preserve-urls-and-orphan-task-audit-v2",
            "preserve-urls-and-orphan-work-audit-v1",
            "preserve-urls-and-orphan-work-audit-v2",
        }),
        handler=prepare_references, postcondition=references_prepared,
    ))
    registry.register_action(DbAdminAction(
        key="app.memory.file_attributes", phase=DbAdminPhase.AFTER_EXPAND,
        checksum="dedicated-original-file-attributes-v1", predicate=needs_file_attributes,
        handler=backfill_file_attributes, postcondition=attributes_backfilled,
    ))
