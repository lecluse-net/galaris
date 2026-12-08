"""Server-owned recall scope shared by Memory commands and virtual file searches."""

from uuid import UUID

from sqlalchemy import select

from app.agent.contracts import DeepMemoryScope
from app.work.facade import memory_scope_for_work
from core.database import get_db

from .models import MemoryContactItem, MemoryTopicContactItem, MemoryTopicContactScope
from .service import projected_topic_item_id


async def resolve_recall_scope(
    *,
    agent_id: int,
    work_id: UUID | None,
    conversation_turn: object | None = None,
) -> tuple[UUID | None, UUID | None]:
    topic_id: UUID | None = None
    contact_item_id: UUID | None = None
    if work_id is not None:
        scope = await memory_scope_for_work(work_id, agent_id=agent_id)
        if scope is not None:
            topic_id, contact_item_id = scope
    elif conversation_turn is not None and getattr(conversation_turn, "agent_id", None) == agent_id:
        from app.conversation.contracts import ConversationTurn
        from app.conversation.facade import current_turn_scope

        if isinstance(conversation_turn, ConversationTurn):
            topic_id, contact_item_id = await current_turn_scope(conversation_turn)
        else:
            raw_topic = getattr(conversation_turn, "topic_id", None)
            raw_contact = getattr(conversation_turn, "contact_memory_item_id", None)
            topic_id = raw_topic if isinstance(raw_topic, UUID) else None
            contact_item_id = raw_contact if isinstance(raw_contact, UUID) else None
    return await projected_topic_item_id(topic_id), contact_item_id


async def require_deep_memory_scope(agent_id: int, turn: object | None, item_id: UUID | None = None) -> None:
    """Keep direct Deep lookups within the same contact scope as ranked recall."""
    if not isinstance(turn, DeepMemoryScope):
        return
    if turn.agent_id != agent_id or turn.contact_memory_item_id is None:
        raise PermissionError("This Deep submission has no authorized Memory contact.")
    if item_id is None:
        return
    current = select(MemoryContactItem.contact_item_id).where(MemoryContactItem.item_id == item_id)
    legacy = (select(MemoryTopicContactScope.contact_item_id)
              .join(MemoryTopicContactItem, MemoryTopicContactItem.scope_id == MemoryTopicContactScope.id)
              .where(MemoryTopicContactItem.item_id == item_id))
    scopes = set(await get_db().scalars(current.union(legacy)))
    if scopes - {turn.contact_memory_item_id}:
        raise PermissionError("This memory is unavailable in the current Deep contact scope.")
