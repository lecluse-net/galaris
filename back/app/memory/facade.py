"""Small public facade for ranked governed-memory search."""

from __future__ import annotations

from collections.abc import Sequence
from datetime import datetime
from uuid import UUID

from .contracts import MemorySearchItem
from .agenda import MemoryAgendaOccurrence as MemoryAgendaOccurrence, memory_agenda as memory_agenda
from .source_access import register_source_evidence_access
from .retrieval import recall_items
from .source_chronology import hit_chronology, parse_source_time_query
from .schemas import (
    MemoryNodeKind,
    MemoryRecallRequest,
    MemoryRecallResult,
    MemoryRoleFilter,
)


async def resolve_recall_scope(*, agent_id: int, task_id: UUID | None,
                               conversation_turn: object | None = None) -> tuple[UUID | None, UUID | None]:
    from .recall_scope import resolve_recall_scope as resolve
    return await resolve(agent_id=agent_id, task_id=task_id, conversation_turn=conversation_turn)


async def record_agenda_context(*, agent_id: int, task_id: UUID | None, memory_ids: Sequence[UUID]) -> None:
    """Retain usage evidence only for memories actually selected into agent context."""
    from .service import record_llm_retrieval
    await record_llm_retrieval(agent_id=agent_id, task_id=task_id,
        item_scores=[(identity, 1.0) for identity in dict.fromkeys(memory_ids)], query="", access_kind="context")


def _search_request(
    text: str,
    *,
    agent_id: int,
    target_at: datetime | None = None,
    exclude_temporal: bool = False,
    keyword: str | None = None,
    filter_topic_item_id: UUID | None = None,
    filter_contact_item_id: UUID | None = None,
    semantic_query: str | None,
    limit: int | None,
    node_kinds: Sequence[MemoryNodeKind],
    memory_role: MemoryRoleFilter | None,
    task_id: UUID | None,
    topic_item_id: UUID | None,
    contact_item_id: UUID | None,
    strict_contact_scope: bool,
    exclude_agent_projections: bool,
    exclude_source_managed: bool,
    require_personal_subject: bool = False,
) -> MemoryRecallRequest:
    return MemoryRecallRequest(
        agent_id=agent_id,
        target_at=target_at,
        exclude_temporal=exclude_temporal,
        keyword=keyword,
        filter_topic_item_id=filter_topic_item_id,
        filter_contact_item_id=filter_contact_item_id,
        query=text,
        semantic_query=semantic_query,
        limit=limit,
        node_kinds=list(node_kinds),
        memory_role=memory_role,
        task_id=task_id,
        topic_item_id=topic_item_id,
        contact_item_id=contact_item_id,
        strict_contact_scope=strict_contact_scope,
        exclude_agent_projections=exclude_agent_projections,
        exclude_source_managed=exclude_source_managed,
        require_personal_subject=require_personal_subject,
    )


async def search_memory(
    text: str,
    *,
    agent_id: int,
    target_at: datetime | None = None,
    exclude_temporal: bool = False,
    keyword: str | None = None,
    filter_topic_item_id: UUID | None = None,
    filter_contact_item_id: UUID | None = None,
    semantic_query: str | None = None,
    limit: int | None = None,
    node_kinds: Sequence[MemoryNodeKind] = (),
    memory_role: MemoryRoleFilter | None = None,
    task_id: UUID | None = None,
    topic_item_id: UUID | None = None,
    contact_item_id: UUID | None = None,
    strict_contact_scope: bool = False,
    exclude_agent_projections: bool = False,
    exclude_source_managed: bool = False,
) -> list[MemorySearchItem]:
    """Return plain relevant items, most relevant first.

    ``agent_id`` is required because ACLs are part of the search contract. The
    ranking strategy is resolved from the live application Params by the
    retrieval service. Scores remain an internal implementation detail.
    """

    result = await search_memory_detailed(
        text,
        agent_id=agent_id,
        target_at=target_at,
        exclude_temporal=exclude_temporal,
        keyword=keyword,
        filter_topic_item_id=filter_topic_item_id,
        filter_contact_item_id=filter_contact_item_id,
        semantic_query=semantic_query,
        limit=limit,
        node_kinds=node_kinds,
        memory_role=memory_role,
        task_id=task_id,
        topic_item_id=topic_item_id,
        contact_item_id=contact_item_id,
        strict_contact_scope=strict_contact_scope,
        exclude_agent_projections=exclude_agent_projections,
        exclude_source_managed=exclude_source_managed,
    )
    items = [
        MemorySearchItem(
            id=hit.item.id,
            title=hit.item.title,
            excerpt=hit.excerpt,
            node_kind=hit.item.node_kind,
            source_refs=tuple(hit.source_refs),
            uri=f"{'document' if hit.item.node_kind == 'document' else 'memory'}://{hit.item.id}",
            revision=hit.item.revision,
            chronology=hit_chronology(hit),
        )
        for hit in result.hits
    ]
    from .indexed_resources import resource_search

    if resource_search is None or not text.strip() or exclude_source_managed:
        return items
    indexed = await resource_search(_search_request(text, agent_id=agent_id, target_at=target_at,
        exclude_temporal=exclude_temporal, keyword=keyword, filter_topic_item_id=filter_topic_item_id,
        filter_contact_item_id=filter_contact_item_id, semantic_query=semantic_query, limit=limit,
        node_kinds=node_kinds, memory_role=memory_role, task_id=task_id, topic_item_id=topic_item_id,
        contact_item_id=contact_item_id, strict_contact_scope=strict_contact_scope,
        exclude_agent_projections=exclude_agent_projections, exclude_source_managed=exclude_source_managed))
    from .reference_questions import parse_reference_question

    chronology = parse_source_time_query(text) if target_at is None else None
    if not indexed and parse_reference_question(text) is None and chronology is None:
        return items
    from core.params import runtime_settings
    from .federated_ranking import FederatedEvidence, rank_federated

    def evidence(item: MemorySearchItem) -> FederatedEvidence:
        return FederatedEvidence(identity=item.uri, title=item.title, excerpt=item.excerpt,
            source_document=item.node_kind in {"document", "file", "attachment"}, chronology=item.chronology,
            contact_match=item.contact_match)

    return rank_federated(text, items, indexed, evidence, chronology=chronology)[:limit or runtime_settings.MEMORY_CONTEXT_MAX_ITEMS]


async def search_memory_detailed(
    text: str,
    *,
    agent_id: int,
    target_at: datetime | None = None,
    exclude_temporal: bool = False,
    keyword: str | None = None,
    filter_topic_item_id: UUID | None = None,
    filter_contact_item_id: UUID | None = None,
    semantic_query: str | None = None,
    limit: int | None = None,
    node_kinds: Sequence[MemoryNodeKind] = (),
    memory_role: MemoryRoleFilter | None = None,
    task_id: UUID | None = None,
    topic_item_id: UUID | None = None,
    contact_item_id: UUID | None = None,
    strict_contact_scope: bool = False,
    exclude_agent_projections: bool = False,
    exclude_source_managed: bool = False,
    record_llm_access: bool = False,
    telemetry_kind: str | None = None,
    require_personal_subject: bool = False,
) -> MemoryRecallResult:
    """Run the canonical search while retaining diagnostics for internal consumers."""

    request = _search_request(
        text,
        agent_id=agent_id,
        target_at=target_at,
        exclude_temporal=exclude_temporal,
        keyword=keyword,
        filter_topic_item_id=filter_topic_item_id,
        filter_contact_item_id=filter_contact_item_id,
        semantic_query=semantic_query,
        limit=limit,
        node_kinds=node_kinds,
        memory_role=memory_role,
        task_id=task_id,
        topic_item_id=topic_item_id,
        contact_item_id=contact_item_id,
        strict_contact_scope=strict_contact_scope,
        exclude_agent_projections=exclude_agent_projections,
        exclude_source_managed=exclude_source_managed,
        require_personal_subject=require_personal_subject,
    )
    return await recall_items(
        request,
        record_llm_access=record_llm_access,
        telemetry_kind=telemetry_kind,
    )


from .attachment_description import record_attachment_description
from .media_analysis import MEDIA_ANALYSIS_SOURCE as MEDIA_ANALYSIS_SOURCE
from .media_analysis import media_analysis_sources as media_analysis_sources
from .media_analysis import read_media_analysis as read_media_analysis
from .media_analysis import record_media_analysis as record_media_analysis
from .dream_actions import dream_action_item, dream_structure_identity
from .attachment_analysis import (
    AttachmentAnalysisSource,
    attachment_analysis_path,
    attachment_analysis_source,
    empty_attachment_items,
    fill_attachment_description,
)


async def reconcile_structure_subject(kind: str, identity: UUID) -> int:
    """Re-read a source under its domain lock; never replay a Dream snapshot."""
    from sqlalchemy import select
    from core.database import get_db
    from app.document import DocumentTag, Document
    from .document_structure import sync_document_structure, sync_folder_structure
    from app.document.interface import lock_tree

    if kind == "folder":
        tag = await get_db().get(DocumentTag, identity)
        if tag is None:
            return 0
        await lock_tree(tag.user_id)
        await sync_folder_structure(tag.user_id)
    else:
        document = await get_db().scalar(select(Document).where(
            Document.id == identity,
        ).with_for_update().execution_options(populate_existing=True))
        if document is None:
            return 0
        await sync_document_structure(document)
    return 1



__all__ = [

           "register_source_evidence_access", "dream_action_item", "dream_structure_identity", "search_memory", "search_memory_detailed", "record_attachment_description", "reconcile_structure_subject",
           "AttachmentAnalysisSource", "attachment_analysis_path", "attachment_analysis_source",
           "empty_attachment_items", "fill_attachment_description"]
