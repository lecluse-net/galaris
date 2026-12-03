"""DbAdmin contributions for rebuildable memory projections."""

from loguru import logger
from sqlalchemy import String, cast, delete, exists, or_, select, text, update, func
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import aliased

from core.dbadmin import DbAdminReconciler, DbAdminRegistry

from .semantic_index import reconcile_embedding_index
from .source_projection import rebuild_source_memories
from .models import MemoryContactIdentity, MemoryItem, MemoryRevision
from .catalogue_projection import reconcile_catalogue_descriptions


_SOURCE_RETENTION = "app.memory.source_projection_retention"
_AGENT_SOURCE_PROJECTIONS = "app.memory.agent_source_projections"
_SOURCE_PROJECTIONS = "app.memory.source_projections"
_LIVE_CONTACTS = "app.memory.live_contacts"
_INTERNAL_USER_IDENTITIES = "app.memory.internal_user_identities"
_TEMPORAL_TIMEZONE = "app.memory.temporal_timezone"
_CATALOGUE_EDITABILITY = "app.memory.catalogue_editability"
_CATALOGUE_DESCRIPTIONS = "app.memory.catalogue_descriptions"
_EDITORIAL_TEXT = "app.memory.editorial_text"
_DOCUMENT_STRUCTURE = "app.memory.document_structure"
_SEMANTIC_INDEX = "app.memory.semantic_index"






async def _reconcile_temporal_timezone(session: AsyncSession) -> None:
    """Keep calendar components while retiring per-memory timezone overrides."""
    for table in ("memory_items", "memory_revisions"):
        # Table names come only from the literal tuples in this reconciler.
        # nosemgrep: python.sqlalchemy.security.audit.avoid-sqlalchemy-text.avoid-sqlalchemy-text
        await session.execute(text(
            f"UPDATE {table} SET temporal = temporal - 'timezone' "
            "WHERE temporal ? 'timezone'"
        ))
    for table in ("memory_items", "memory_revisions", "memory_candidates", "memory_sources"):
        # Table names come only from the literal tuples in this reconciler.
        # nosemgrep: python.sqlalchemy.security.audit.avoid-sqlalchemy-text.avoid-sqlalchemy-text
        await session.execute(text(
            f"UPDATE {table} SET metadata = jsonb_set(metadata, '{{temporal}}', "
            "(metadata -> 'temporal') - 'timezone') "
            "WHERE jsonb_typeof(metadata -> 'temporal') = 'object' "
            "AND (metadata -> 'temporal') ? 'timezone'"
        ))


async def _reconcile_catalogue_editability(session: AsyncSession) -> None:
    """Upgrade old generated fiches once; later explicit read-only choices survive."""
    await session.execute(update(MemoryItem).where(
        MemoryItem.managed_source_kind == "file_catalogue",
        MemoryItem.node_kind.in_(("file", "directory")),
        MemoryItem.metadata_["catalogue_editable"].as_boolean().is_not(True),
    ).values(read_only=False, metadata_=MemoryItem.metadata_.op("||")(func.jsonb_build_object("catalogue_editable", True))))


async def _reconcile_catalogue_descriptions(_session: AsyncSession) -> None:
    await reconcile_catalogue_descriptions()


async def _reconcile_internal_user_identities(session: AsyncSession) -> None:
    """Retire only native Chat aliases already represented by the same user."""
    user_identity = aliased(MemoryContactIdentity)
    await session.execute(
        delete(MemoryContactIdentity).where(
            MemoryContactIdentity.identity_kind == "messenger",
            MemoryContactIdentity.namespace == "internal",
            exists(select(user_identity.id).where(
                user_identity.contact_item_id == MemoryContactIdentity.contact_item_id,
                user_identity.owner_agent_id == MemoryContactIdentity.owner_agent_id,
                user_identity.identity_kind == "galaris_user",
                user_identity.namespace == "galaris",
                user_identity.external_id == cast(user_identity.galaris_user_id, String),
                MemoryContactIdentity.external_id == "user:" + cast(user_identity.galaris_user_id, String),
            )),
        )
    )


async def _reconcile_live_contacts(session: AsyncSession) -> None:
    """Retire generated contact bodies while preserving canonical data/history."""
    contacts = select(MemoryItem.id).where(
        MemoryItem.source_managed.is_(True),
        MemoryItem.managed_source_kind == "messenger_contact",
    ).execution_options(include_historized=True)
    await session.execute(update(MemoryItem).where(MemoryItem.id.in_(contacts), or_(
        MemoryItem.memory_content.is_not(None), MemoryItem.memory_content_type != "text",
        MemoryItem.memory_media_type != "application/json", MemoryItem.memory_content_profile_version.is_not(None),
    )).values(
        memory_content=None, memory_content_type="text",
        memory_media_type="application/json", memory_content_profile_version=None,
        updated_at=MemoryItem.updated_at,
    ).execution_options(include_historized=True))
    await session.execute(update(MemoryRevision).where(MemoryRevision.item_id.in_(contacts), or_(
        MemoryRevision.content.is_not(None), MemoryRevision.content_type != "text",
        MemoryRevision.media_type != "application/json", MemoryRevision.content_profile_version.is_not(None),
    )).values(
        content=None, content_type="text", media_type="application/json", content_profile_version=None,
    ))


async def _reconcile_source_projections(
    _session: AsyncSession, *, reconcile_retention: bool = True, reconcile_agents: bool = True,
) -> None:
    result = await rebuild_source_memories(missing_only=True, reconcile_retention=reconcile_retention,
                                          reconcile_agents=reconcile_agents)
    logger.info("Source-memory reconciliation: {}", result.model_dump())
    if result.failures:
        raise RuntimeError(
            "Source-memory reconciliation failed for: " + ", ".join(result.failures)
        )


async def _reconcile_source_projections_after_native_retention(session: AsyncSession) -> None:
    await _reconcile_source_projections(session, reconcile_retention=False)


async def _reconcile_goal_projections_after_native_agents(session: AsyncSession) -> None:
    await _reconcile_source_projections(session, reconcile_retention=False, reconcile_agents=False)


async def _reconcile_semantic_index(_session: AsyncSession) -> None:
    result = await reconcile_embedding_index(missing_only=True)
    logger.info("Semantic-memory reconciliation: {}", result.model_dump())


async def _reconcile_document_structure(_session: AsyncSession) -> None:
    from .document_structure import reconcile_document_structure
    await reconcile_document_structure()






def register_dbadmin(registry: DbAdminRegistry) -> None:
    native = registry.native_reconciler_keys("app.memory")
    native_retention = _SOURCE_RETENTION in native
    native_agents = _AGENT_SOURCE_PROJECTIONS in native
    if native:
        registry.register_native_reconcilers("app.memory")
    if _LIVE_CONTACTS not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_LIVE_CONTACTS, handler=_reconcile_live_contacts,
            depends_on=("app.memory.source_projections",),
        ))
    if _INTERNAL_USER_IDENTITIES not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_INTERNAL_USER_IDENTITIES, handler=_reconcile_internal_user_identities,
            depends_on=("app.memory.source_projections",),
        ))
    registry.register_native_actions("app.memory.inline_text")
    registry.register_native_actions("app.memory.references")
    if _TEMPORAL_TIMEZONE not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_TEMPORAL_TIMEZONE, handler=_reconcile_temporal_timezone,
        ))
    if _CATALOGUE_DESCRIPTIONS not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_CATALOGUE_DESCRIPTIONS, handler=_reconcile_catalogue_descriptions,
            depends_on=("app.memory.editorial_text",),
        ))
    if _CATALOGUE_EDITABILITY not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_CATALOGUE_EDITABILITY, handler=_reconcile_catalogue_editability,
        ))
    if _DOCUMENT_STRUCTURE not in native:
        registry.register_reconciler(DbAdminReconciler(
            key=_DOCUMENT_STRUCTURE, handler=_reconcile_document_structure,
            depends_on=(_EDITORIAL_TEXT,),
        ))
    registry.register_native_actions("app.memory")
    if "app.memory.editorial_html" not in registry.native_action_keys("app.memory"):
        from .html_migration import register_html_conversion

        register_html_conversion(registry)
    if _EDITORIAL_TEXT not in native:
        from .html_migration import rebuild_html_text
        registry.register_reconciler(DbAdminReconciler(
            key=_EDITORIAL_TEXT, handler=rebuild_html_text,
            depends_on=("app.memory.source_projections", "app.memory.live_contacts"),
        ))
    if _SOURCE_PROJECTIONS not in native:
        source_handler = (_reconcile_goal_projections_after_native_agents if native_agents
                          else _reconcile_source_projections_after_native_retention if native_retention
                          else _reconcile_source_projections)
        registry.register_reconciler(
            DbAdminReconciler(
                key=_SOURCE_PROJECTIONS,
                handler=source_handler,
                depends_on=("app.agent.initial_galaris", "app.llm.current_profile", "app.memory.temporal_timezone",
                            "app.memory.goal_document_paths", *([_SOURCE_RETENTION] if native_retention else []),
                            *([_AGENT_SOURCE_PROJECTIONS] if native_agents else [])),
            )
        )
    if _SEMANTIC_INDEX not in native:
        registry.register_reconciler(
            DbAdminReconciler(
                key=_SEMANTIC_INDEX,
                handler=_reconcile_semantic_index,
                depends_on=("app.memory.source_projections", "app.memory.editorial_text", "app.memory.catalogue_descriptions"),
                required=False,
            )
        )
