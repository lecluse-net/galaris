"""Public conversation chronology consumed by background work observers."""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass
from datetime import datetime

from uuid import UUID

from sqlalchemy import and_, or_, select
from sqlalchemy.sql.elements import ColumnElement

from core.database import get_db

from .models import Work


@dataclass(frozen=True, slots=True)
class ConversationFollowup:
    """The immediate Work following another work item in one logical conversation."""

    work_id: UUID
    objective: str
    created_at: datetime
    sender_is_ai: bool = False


@dataclass(frozen=True, slots=True)
class ConversationPredecessor:
    """The previous root work item and opaque scope of one logical conversation."""

    work_id: UUID
    created_at: datetime
    scope_hash: str


@dataclass(frozen=True, slots=True)
class ConversationScope:
    """Opaque stable identity safe to expose across domain boundaries."""

    kind: str
    channel: str
    scope_hash: str


def _api_conversation_id(work: Work) -> str | None:
    data = work.data if isinstance(work.data, dict) else {}
    value = str(data.get("conversation_id") or "").strip()
    return value or None


def _scope_parts(
    work: Work,
) -> tuple[dict[str, object], ColumnElement[bool]] | None:
    if work.agent_id is None or work.parent_id is not None:
        return None
    platform = str(work.message_platform or "").strip()
    platform_filter = (
        Work.message_platform.is_(None)
        if work.message_platform is None
        else Work.message_platform == work.message_platform
    )
    room_id = str(work.message_group_id or "").strip()
    if room_id:
        connection_filter = (
            Work.messenger_connection_id.is_(None)
            if work.messenger_connection_id is None
            else Work.messenger_connection_id == work.messenger_connection_id
        )
        return (
            {
                "kind": "messenger",
                "agent_id": work.agent_id,
                "connection_id": work.messenger_connection_id,
                "platform": platform,
                "room_id": room_id,
            },
            and_(
                platform_filter,
                connection_filter,
                Work.message_group_id == room_id,
            ),
        )
    conversation_id = _api_conversation_id(work)
    if conversation_id is None:
        return None
    return (
        {
            "kind": "api",
            "agent_id": work.agent_id,
            "platform": platform,
            "conversation_id": conversation_id,
        },
        and_(
            platform_filter,
            Work.message_group_id.is_(None),
            Work.data["conversation_id"].as_string() == conversation_id,
        ),
    )


def get_conversation_scope(work: Work) -> ConversationScope | None:
    """Return a hash, never the connection, room, or external conversation id."""

    parts = _scope_parts(work)
    if parts is None:
        return None
    scope_data, _scope_filter = parts
    serialized_scope = json.dumps(
        scope_data,
        ensure_ascii=True,
        separators=(",", ":"),
        sort_keys=True,
    )
    return ConversationScope(
        kind=str(scope_data["kind"]),
        channel=str(scope_data.get("platform") or scope_data["kind"]),
        scope_hash=hashlib.sha256(
            serialized_scope.encode("utf-8")
        ).hexdigest(),
    )


async def get_conversation_followup(work: Work) -> ConversationFollowup | None:
    """Return the immediate chronological successor in the same conversation.

    Messaging conversations use the exact server-owned connection and room. API
    conversations without a room use their persisted ``conversation_id``. WorkItems
    without either stable scope deliberately have no conversational successor.
    """

    if work.agent_id is None:
        return None

    platform_filter = (
        Work.message_platform.is_(None)
        if work.message_platform is None
        else Work.message_platform == work.message_platform
    )
    room_id = str(work.message_group_id or "").strip()
    if room_id:
        connection_filter = (
            Work.messenger_connection_id.is_(None)
            if work.messenger_connection_id is None
            else Work.messenger_connection_id == work.messenger_connection_id
        )
        scope_filter = and_(
            connection_filter,
            Work.message_group_id == room_id,
        )
    else:
        conversation_id = _api_conversation_id(work)
        if conversation_id is None:
            return None
        scope_filter = and_(
            Work.message_group_id.is_(None),
            Work.data["conversation_id"].as_string() == conversation_id,
        )

    next_work = await get_db().scalar(
        select(Work)
        .where(
            Work.deleted_at.is_(None),
            Work.agent_id == work.agent_id,
            platform_filter,
            scope_filter,
            or_(
                Work.created_at > work.created_at,
                and_(Work.created_at == work.created_at, Work.id > work.id),
            ),
        )
        .order_by(Work.created_at, Work.id)
        .limit(1)
    )
    if next_work is None:
        return None
    return ConversationFollowup(
        work_id=next_work.id,
        objective=str(next_work.objective or "").strip(),
        created_at=next_work.created_at,
        sender_is_ai=bool(
            next_work.ai
            or (
                isinstance(next_work.data, dict)
                and next_work.data.get("sender_is_ai")
            )
        ),
    )


async def get_conversation_predecessor(
    work: Work,
) -> ConversationPredecessor | None:
    """Return the previous root work item in the same stable conversation scope."""

    parts = _scope_parts(work)
    scope = get_conversation_scope(work)
    if parts is None or scope is None or work.agent_id is None:
        return None
    _scope_data, scope_filter = parts

    previous = await get_db().scalar(
        select(Work)
        .where(
            Work.deleted_at.is_(None),
            Work.agent_id == work.agent_id,
            Work.parent_id.is_(None),
            scope_filter,
            or_(
                Work.created_at < work.created_at,
                and_(Work.created_at == work.created_at, Work.id < work.id),
            ),
        )
        .order_by(Work.created_at.desc(), Work.id.desc())
        .limit(1)
    )
    if previous is None:
        return None
    return ConversationPredecessor(
        work_id=previous.id,
        created_at=previous.created_at,
        scope_hash=scope.scope_hash,
    )


__all__ = [
    "ConversationFollowup",
    "ConversationPredecessor",
    "ConversationScope",
    "get_conversation_followup",
    "get_conversation_predecessor",
    "get_conversation_scope",
]
