"""Canonical persistence facade for Galaris' Chat application.

Chat owns product policy and internal binary storage. This module keeps every ORM
read/write in the Messenger domain and returns stable DTOs to that application.
"""

from __future__ import annotations

import asyncio
import re
from collections.abc import Collection, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from typing import Literal, cast
from uuid import UUID, uuid4

from loguru import logger
from sqlalchemy import ColumnElement, Select, String, and_, case, cast as sql_cast, func, or_, select, tuple_, true, update
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.orm import aliased

from core.database import get_db, get_db_session
from core.storage import rename_stored_file
from core.i18n import normalize_language
from core.user import UserModel as User
from core.util import visible_text

from app.agent import Agent
from app.connection import Connection
from app.services import ServiceModel as Service
from app.services.contracts import EditorToolSurface, MCP_PRESENTATIONS_KEY, read_presentations

from . import journal
from .events import notify_personal_scope_change
from .document_focus import DocumentFocus
from .process_editor_context import PROCESS_EDITOR_CONTEXT_KEY, ProcessEditorContext
from .contracts import EDITOR_TOOL_SURFACE_KEY
from ._observations import (
    ObservedMessengerFile,
    ObservedMessengerMessage,
    ObservedMessengerRoom,
    ObservedMessengerUser,
)
from .contracts import (
    CHAT_SCREEN_SOURCE_KEY,
    ChatParticipant,
    ChatViewerAgent,
    NativeInteractionAnswer,
    NativeMessengerAgent,
    NativeMessengerAgentProfile,
    NativeMessengerConnection,
    NativeMessengerFile,
    NativeMessengerFileAccess,
    NativeMessengerIdentityMapping,
    NativeMessengerMember,
    NativeMessengerMessage,
    NativeMessengerInteraction,
    NativeMessengerMessagePage,
    NativeMessengerRoom,
    NativeMessengerRoomPage,
    resolve_effective_topic_id,
    COMPOSER_TEXT_FORMAT_KEY,
    CHAT_EXPECTED_DEEP_KEY,
    ComposerTextFormat,
)
from .interface import HistoryPage
from .models import (
    CONVERSATION_OUTPUT_PENDING_METADATA_KEY,
    WORK_REQUESTED_METADATA_KEY,
    DISPLAYED_DOCUMENT_METADATA_KEY,
    WORK_REASONING_EFFORT_METADATA_KEY,
    Attachment,
    Capability,
    File,
    Message,
    MessengerUser,
    Room,
    RoomUser,
)
from .resource_reference import attachment_resource_uri
from .user_service import enrich_messenger_users, resolve_messenger_user
from .native_interactions import message_interaction_answers, message_interactions, pending_room_question_deadlines
from .facade import get_messenger, get_spec, is_kind_enabled, kind_for_tool
from .ingest import fetch_bytes
from .configuration import is_messenger_connection_active, messenger_connection_active


CHAT_TOOL_CODE = "chat"
INTERNAL_PLATFORM = "internal"
MAIL_TOOL_CODE = "mail"
_nextcloud_history_sync_locks: dict[UUID, asyncio.Lock] = {}
_VISIBLE_WORK_CONTROL_DIRECTIVE_RE = re.compile(
    r"(?<!\w)@(?:work|eff(?:ort)?)\b(?:[ \t]+)?",
    re.IGNORECASE,
)


def human_external_id(user_id: int) -> str:
    return f"user:{user_id}"


def agent_external_id(agent_id: int) -> str:
    return f"agent:{agent_id}"


def _visible_message_text(value: str) -> str:
    """Hide persisted Work controls only when projecting a message to Chat."""

    return _VISIBLE_WORK_CONTROL_DIRECTIVE_RE.sub("", value).strip()


async def _internal_tool() -> Service | None:
    return await get_db().scalar(select(Service).where(Service.code == CHAT_TOOL_CODE))


async def internal_connection(connection_id: int) -> NativeMessengerConnection | None:
    row = (
        await get_db().execute(
            select(Connection, Service, Agent, messenger_connection_active())
            .join(Service, Service.id == Connection.service_id)
            .join(Agent, Agent.id == Connection.agent_id)
            .where(
                Connection.id == connection_id,
                Service.code == CHAT_TOOL_CODE,
            )
        )
    ).one_or_none()
    if row is None:
        return None
    connection, tool, agent, active = row
    name = " ".join(
        part for part in (agent.first_name, agent.last_name) if part
    ).strip() or agent.code
    return NativeMessengerConnection(
        connection_id=connection.id,
        service_id=tool.id,
        service_code=tool.code,
        agent_id=agent.id,
        agent_code=agent.code,
        agent_name=name,
        active=bool(active),
    )


async def search_internal_users(
    connection_id: int,
    query: str,
) -> list[ObservedMessengerUser]:
    """Discover platform users and colleagues independently of prior conversations.

    Discovery grants neither contact permission nor room access. Inactive humans,
    deleted agents and the calling agent are excluded; send guards remain authoritative.
    """

    scope = await internal_connection(connection_id)
    if scope is None or not scope.active:
        return []

    value = query.strip()[:500].lower()
    terms = value.split()
    exact_address = re.fullmatch(r"(?:user|agent):[0-9]+", value) is not None
    human_text = func.lower(func.concat_ws(
        " ", User.display_name, User.email, func.concat("user:", User.id),
    ))
    agent_text = func.lower(func.concat_ws(
        " ", Agent.first_name, Agent.last_name, Agent.code, Agent.job_title,
        func.concat("agent:", Agent.id),
    ))
    users = (await get_db().scalars(
        select(User).where(
            User.is_active.is_(True),
            *(human_text.contains(term, autoescape=True) for term in terms),
            func.concat("user:", User.id) == value if exact_address else true(),
        ).order_by(User.display_name, User.email, User.id)
    )).all()
    agents = (await get_db().execute(
        select(Agent.id, Agent.first_name, Agent.last_name, Agent.code).where(
            Agent.id != scope.agent_id,
            *(agent_text.contains(term, autoescape=True) for term in terms),
            func.concat("agent:", Agent.id) == value if exact_address else true(),
        ).order_by(Agent.first_name, Agent.last_name, Agent.id)
    )).all()

    people: list[ObservedMessengerUser] = []
    for user in users:
        # Preserve the proven account link when the ordinary Messenger boundary
        # synchronizes this identity, including users who have never opened Chat.
        await _ensure_human(scope.service_id, user)
        people.append(ObservedMessengerUser(
            id=human_external_id(user.id),
            display_name=user.display_name or user.email,
            connection_id=connection_id,
            service_id=scope.service_id,
        ))
    people.extend(ObservedMessengerUser(
        id=agent_external_id(agent.id),
        display_name=" ".join(part for part in (agent.first_name, agent.last_name) if part) or agent.code,
        agent_id=agent.id,
        connection_id=connection_id,
        service_id=scope.service_id,
    ) for agent in agents)
    return sorted(people, key=lambda person: (person.display_name.casefold(), person.id))


async def internal_direct_room_observation(
    connection_id: int,
    user_external_id: str,
) -> ObservedMessengerRoom | None:
    """Resolve the most recently active direct Chat room for one human."""

    room = await get_db().scalar(
        select(Room)
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .join(User, User.id == MessengerUser.galaris_user_id)
        .where(
            Room.connection_id == connection_id,
            Room.kind == "direct",
            MessengerUser.external_id == user_external_id,
            MessengerUser.is_ai.is_(False),
            User.is_active.is_(True),
        )
        .order_by(
            func.coalesce(Room.updated_at, Room.created_at).desc(),
            Room.id.desc(),
        )
        .limit(1)
    )
    if room is None:
        return None
    return ObservedMessengerRoom(
        id=room.external_id,
        local_id=room.id,
        label=room.label,
        kind="direct",
        conversation_type=cast(Literal["audio", "text"], room.conversation_type),
        connection_id=connection_id,
    )


async def list_internal_agents(
    *,
    actor_user_id: int,
    agent_ids: Collection[int] | None = None,
) -> list[NativeMessengerAgent]:
    agents, _ = await list_internal_agent_page(
        actor_user_id=actor_user_id, agent_ids=agent_ids
    )
    return agents


async def list_internal_agent_page(
    *,
    actor_user_id: int,
    agent_ids: Collection[int] | None = None,
    search: str = "",
    active_only: bool = False,
    page: int = 1,
    page_size: int | None = None,
) -> tuple[list[NativeMessengerAgent], int]:
    query = (
        select(Connection, Agent, messenger_connection_active())
            .join(Service, Service.id == Connection.service_id)
            .join(Agent, Agent.id == Connection.agent_id)
            .where(Service.code == CHAT_TOOL_CODE)
            .order_by(Agent.first_name, Agent.last_name, Agent.id)
    )
    if agent_ids is not None:
        query = query.where(Agent.id.in_(agent_ids))
    if active_only:
        query = query.where(messenger_connection_active())
    if search.strip():
        name = func.trim(func.concat_ws(" ", Agent.first_name, Agent.last_name))
        query = query.where(or_(
            func.lower(name).contains(search.strip().lower(), autoescape=True),
            func.lower(Agent.code).contains(search.strip().lower(), autoescape=True),
        ))
    total = int(await get_db().scalar(
        select(func.count()).select_from(query.order_by(None).subquery())
    ) or 0)
    if page_size is not None:
        query = query.offset((page - 1) * page_size).limit(page_size)
    rows = (await get_db().execute(query)).all()
    agents = [
        NativeMessengerAgent(
            agent_id=agent.id,
            connection_id=connection.id,
            code=agent.code,
            display_name=(
                " ".join(
                    part for part in (agent.first_name, agent.last_name) if part
                ).strip()
                or agent.code
            ),
            job_title=agent.job_title,
            personality_preview=_personality_preview(agent.personality),
            active=bool(active),
        )
        for connection, agent, active in rows
    ]
    labels = await _internal_room_labels(
        actor_user_id, [agent.connection_id for agent in agents]
    )
    for agent in agents:
        agent.suggested_room_label = _next_internal_room_label(
            agent.display_name, labels.get(agent.connection_id, set())
        )
    return agents, total


def _personality_preview(personality: str | None) -> str:
    if not personality:
        return ""
    text = " ".join(visible_text(personality).split())
    return text if len(text) <= 240 else text[:239].rstrip() + "…"


def _tool_source(tool: Service) -> str:
    config = tool.messenger_config or {}
    return str(config.get("service") or tool.code).strip().lower()


async def list_chat_identity_mappings(user_id: int) -> list[NativeMessengerIdentityMapping]:
    """List the current user's external identity for each messaging Service."""

    rows = (
        await get_db().execute(
            select(Service, MessengerUser)
            .outerjoin(
                MessengerUser,
                and_(
                    MessengerUser.service_id == Service.id,
                    MessengerUser.galaris_user_id == user_id,
                ),
            )
            .where(
                Service.messenger_config.is_not(None),
                Service.code != CHAT_TOOL_CODE,
            )
            .order_by(Service.label, Service.id)
        )
    ).all()
    return [
        NativeMessengerIdentityMapping(
            service_id=tool.id,
            service_code=tool.code,
            service_label=tool.label,
            source=_tool_source(tool),
            external_id=identity.external_id if identity is not None else None,
            display_name=identity.display_name if identity is not None else None,
        )
        for tool, identity in rows
    ]


async def list_chat_viewer_agents(
    *,
    agent_ids: Collection[int] | None = None,
) -> list[ChatViewerAgent]:
    query = (
        select(Agent)
            .join(MessengerUser, MessengerUser.agent_id == Agent.id)
            .join(RoomUser, RoomUser.user_id == MessengerUser.id)
            .distinct()
            .order_by(Agent.first_name, Agent.last_name, Agent.id)
    )
    if agent_ids is not None:
        query = query.where(Agent.id.in_(agent_ids))
    rows = (await get_db().execute(query)).scalars().all()
    return [
        ChatViewerAgent(
            agent_id=agent.id,
            code=agent.code,
            display_name=(
                " ".join(
                    part for part in (agent.first_name, agent.last_name) if part
                ).strip()
                or agent.code
            ),
        )
        for agent in rows
    ]


async def set_chat_identity_mapping(
    user_id: int,
    service_id: int,
    external_id: str,
) -> NativeMessengerIdentityMapping | None:
    """Link one exact remote identity to the authenticated Galaris user."""

    normalized = external_id[:512].strip()
    if not normalized:
        raise ValueError("An external Messenger identity is required.")
    tool = await get_db().get(Service, service_id)
    if (
        tool is None
        or tool.code == CHAT_TOOL_CODE
        or tool.messenger_config is None
    ):
        return None
    target = await get_db().scalar(
        select(MessengerUser)
        .where(
            MessengerUser.service_id == service_id,
            MessengerUser.external_id == normalized,
        )
        .with_for_update()
    )
    if target is not None and target.galaris_user_id not in {None, user_id}:
        raise PermissionError("This external identity is already linked to another user.")
    await get_db().execute(
        update(MessengerUser)
        .where(
            MessengerUser.service_id == service_id,
            MessengerUser.galaris_user_id == user_id,
            MessengerUser.external_id != normalized,
        )
        .values(galaris_user_id=None)
    )
    if target is None:
        identity_id = await resolve_messenger_user(
            service_id=service_id,
            external_id=normalized,
            display_name=normalized,
            galaris_user_id=user_id,
        )
        target = await get_db().get(MessengerUser, identity_id)
    elif target.galaris_user_id != user_id:
        target.galaris_user_id = user_id
    notify_personal_scope_change(user_id)
    await get_db().commit()
    if target is None:
        return None
    return NativeMessengerIdentityMapping(
        service_id=tool.id,
        service_code=tool.code,
        service_label=tool.label,
        source=_tool_source(tool),
        external_id=target.external_id,
        display_name=target.display_name,
    )


async def clear_chat_identity_mapping(user_id: int, service_id: int) -> bool:
    cleared_id = await get_db().scalar(
        update(MessengerUser)
        .where(
            MessengerUser.service_id == service_id,
            MessengerUser.galaris_user_id == user_id,
        )
        .values(galaris_user_id=None)
        .returning(MessengerUser.id)
    )
    if cleared_id is not None:
        notify_personal_scope_change(user_id)
    await get_db().commit()
    return cleared_id is not None


async def internal_agent_avatar(agent_id: int) -> bytes | None:
    """Return the avatar of an agent displayed by the unified Chat application."""

    return await get_db().scalar(
        select(Agent.avatar).where(Agent.id == agent_id)
    )


async def internal_agent_profile(agent_id: int) -> NativeMessengerAgentProfile | None:
    """Read only the presentation fields of an active Chat recipient."""
    row = (await get_db().execute(
        select(Agent.job_title, Agent.job_description, Agent.personality)
        .join(Connection, Connection.agent_id == Agent.id)
        .join(Service, Service.id == Connection.service_id)
        .where(
            Agent.id == agent_id, Agent.deleted_at.is_(None),
            Service.code == CHAT_TOOL_CODE, messenger_connection_active(),
        )
        .limit(1)
    )).one_or_none()
    if row is None:
        return None
    return NativeMessengerAgentProfile(
        job_title=row.job_title, job_description=row.job_description, personality=row.personality,
    )


async def _ensure_human(service_id: int, user: User) -> UUID:
    return await resolve_messenger_user(
        service_id=service_id,
        external_id=human_external_id(user.id),
        display_name=user.display_name or user.email,
        galaris_user_id=user.id,
        is_ai=False,
    )


async def _ensure_agent(service_id: int, agent: Agent) -> UUID:
    display_name = " ".join(
        part for part in (agent.first_name, agent.last_name) if part
    ).strip() or agent.code
    return await resolve_messenger_user(
        service_id=service_id,
        external_id=agent_external_id(agent.id),
        display_name=display_name,
        agent_id=agent.id,
        is_ai=True,
    )


async def _internal_room_labels(
    actor_user_id: int, connection_ids: Collection[int],
) -> dict[int, set[str]]:
    """Read the owner's visible names, including archived rooms, without pagination."""
    if not connection_ids:
        return {}
    rows = (await get_db().execute(
        select(Room.connection_id, func.coalesce(RoomUser.custom_label, Room.label))
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(
            Room.connection_id.in_(connection_ids),
            Room.kind == "direct",
            Room.conversation_type == "text",
            MessengerUser.external_id == human_external_id(actor_user_id),
            MessengerUser.is_ai.is_(False),
            RoomUser.role == "owner",
        )
    )).all()
    labels: dict[int, set[str]] = {}
    for connection_id, label in rows:
        labels.setdefault(connection_id, set()).add(label)
    return labels


def _next_internal_room_label(
    base_label: str,
    existing_labels: Collection[str],
) -> str:
    normalized_base = base_label.strip()[:500]
    if normalized_base not in existing_labels:
        return normalized_base
    suffix_number = 2
    numbered = re.fullmatch(r"(.+) \(([0-9]+)\)", normalized_base)
    if numbered is not None and int(numbered[2]) >= 2:
        normalized_base = numbered[1]
        suffix_number = int(numbered[2]) + 1
    while True:
        suffix = f" ({suffix_number})"
        candidate = f"{normalized_base[: 500 - len(suffix)].rstrip()}{suffix}"
        if candidate not in existing_labels:
            return candidate
        suffix_number += 1


async def create_internal_room(
    *,
    actor_user_id: int,
    agent_id: int,
    label: str | None = None,
    topic_id: UUID | None = None,
    show_last_message: bool = True,
    commit: bool = True,
) -> NativeMessengerRoom | None:
    tool = await _internal_tool()
    if tool is None:
        return None
    actor = await get_db().scalar(select(User).where(User.id == actor_user_id, User.is_active.is_(True)))
    if actor is None:
        return None
    row = (
        await get_db().execute(
            select(Connection, Agent)
            .join(Service, Service.id == Connection.service_id)
            .join(Agent, Agent.id == Connection.agent_id)
            .where(
                Connection.service_id == tool.id,
                Connection.agent_id == agent_id,
                messenger_connection_active(),
            )
            # Serialize labels while allowing a concurrent journal write to
            # take the key-share locks needed to reference these rows.
            .with_for_update(key_share=True)
        )
    ).one_or_none()
    if row is None:
        return None
    connection, agent = row
    # The journal resolves identities in external-ID order: agent, then human.
    agent_identity_id = await _ensure_agent(tool.id, agent)
    actor_identity_id = await _ensure_human(tool.id, actor)
    agent_label = (
        " ".join(
            part for part in (agent.first_name, agent.last_name) if part
        ).strip()
        or agent.code
    )
    existing_labels = (await _internal_room_labels(actor_user_id, [connection.id])).get(
        connection.id, set()
    )
    normalized_label = label.strip()[:500] if label is not None else ""
    room_id = uuid4()
    room = Room(
        id=room_id,
        connection_id=connection.id,
        external_id=f"chat:direct:{agent_id}:{actor_user_id}:{room_id}",
        label=_next_internal_room_label(normalized_label or agent_label, existing_labels),
        kind="direct",
        conversation_type="text",
        topic_id=topic_id,
    )
    get_db().add(room)
    await get_db().flush()
    await _upsert_membership(room.id, agent_identity_id, role="member")
    await _upsert_membership(room.id, actor_identity_id, role="owner")
    await get_db().execute(
        update(RoomUser)
        .where(
            RoomUser.room_id == room.id,
            RoomUser.user_id == actor_identity_id,
        )
        .values(show_last_message=show_last_message)
    )
    if commit:
        await get_db().commit()
    return await get_internal_room(actor_user_id, room.id)


async def copy_internal_history(
    actor_user_id: int, source_room_id: UUID, target_room_id: UUID, message_ids: Collection[UUID],
) -> dict[UUID, Message]:
    """Clone selected journal messages without firing admission or delivery hooks."""
    db = get_db()
    source = await get_internal_room(actor_user_id, source_room_id)
    target = await get_internal_room(actor_user_id, target_room_id)
    if source is None or target is None or source.connection_id != target.connection_id:
        raise PermissionError("The rooms must use the same accessible Chat connection.")
    messages = (await db.scalars(select(Message).where(
        Message.id.in_(message_ids), Message.messenger_room_id == source_room_id,
    ).order_by(Message.journal_position))).all()
    if len(messages) != len(message_ids):
        raise LookupError("Part of the conversation history is unavailable.")
    copies = {message.id: uuid4() for message in messages}
    external_ids = {message.remote_message_id: str(copies[message.id]) for message in messages}
    from .resource_reference import attachment_resource_uri

    assets: dict[UUID, list[UUID]] = {}
    for message_id, file_id in (await db.execute(select(Attachment.message_id, Attachment.file_id)
        .where(Attachment.message_id.in_(message_ids)).order_by(Attachment.position))).all():
        assets.setdefault(message_id, []).append(file_id)
    clones: dict[UUID, Message] = {}
    for message in messages:
        resources = [*message.resource_uris, *(attachment_resource_uri("chat", source.external_id, file_id)
                                               for file_id in assets.get(message.id, []))]
        clone = Message(
            id=copies[message.id], connection_id=target.connection_id, service_id=message.service_id,
            platform="internal", remote_message_id=str(copies[message.id]), direction=message.direction,
            messenger_room_id=target_room_id, room_id=target.external_id, messenger_user_id=message.messenger_user_id,
            sender_messenger_user_id=message.sender_messenger_user_id, user_id=message.user_id,
            requester_user_id=message.requester_user_id, text=message.text, status=message.status,
            topic_id=message.topic_id, contact_memory_item_id=message.contact_memory_item_id,
            reply_to=external_ids.get(message.reply_to) if message.reply_to is not None else None,
            counts_as_unread=False, created_at=message.created_at,
            metadata_={"resource_uris": list(dict.fromkeys(resources))},
        )
        db.add(clone)
        clones[message.id] = clone
    await db.flush()
    return clones


async def _upsert_membership(room_id: UUID, user_id: UUID, *, role: str) -> None:
    await get_db().execute(
        pg_insert(RoomUser)
        .values(room_id=room_id, user_id=user_id, role=role)
        .on_conflict_do_update(
            index_elements=[RoomUser.room_id, RoomUser.user_id],
            set_={"role": role},
        )
    )


def _internal_membership_query(user_id: int, room_id: UUID) -> Select[tuple[Room, RoomUser, MessengerUser, Connection]]:
    return (
        select(Room, RoomUser, MessengerUser, Connection)
        .join(Connection, Connection.id == Room.connection_id)
        .join(Service, Service.id == Connection.service_id)
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(
            Room.id == room_id,
            Room.kind == "direct",
            Service.code == CHAT_TOOL_CODE,
            MessengerUser.external_id == human_external_id(user_id),
            RoomUser.role == "owner",
        )
    )


async def room_membership(
    user_id: int, room_id: UUID, *, lock: bool = False,
) -> tuple[Room, RoomUser, MessengerUser, Connection] | None:
    statement = _internal_membership_query(user_id, room_id)
    if lock:
        statement = statement.with_for_update(of=RoomUser)
    row = (await get_db().execute(statement)).one_or_none()
    return cast(tuple[Room, RoomUser, MessengerUser, Connection] | None, row)


async def has_room_access(user_id: int, room_id: UUID) -> bool:
    return await room_membership(user_id, room_id) is not None


async def can_view_internal_room(user_id: int, room_id: UUID) -> bool:
    """Match the native owner view, including the availability of its agent."""
    query = _internal_membership_query(user_id, room_id).join(Agent, Agent.id == Connection.agent_id)
    return await get_db().scalar(query.with_only_columns(Room.id)) is not None


def _chat_membership_query(user_id: int) -> Select[tuple[Room, RoomUser, MessengerUser, Connection, Service]]:
    return (
        select(Room, RoomUser, MessengerUser, Connection, Service)
        .join(Connection, Connection.id == Room.connection_id)
        .join(Service, Service.id == Connection.service_id)
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(
            Room.conversation_type == "text",
            or_(
                MessengerUser.galaris_user_id == user_id,
                and_(
                    Service.code == CHAT_TOOL_CODE,
                    MessengerUser.external_id == human_external_id(user_id),
                ),
            ),
        )
    )


async def chat_room_membership(
    user_id: int, room_id: UUID, *, lock: bool = False,
) -> tuple[Room, RoomUser, MessengerUser, Connection, Service] | None:
    statement = _chat_membership_query(user_id).where(Room.id == room_id)
    if lock:
        statement = statement.with_for_update(of=RoomUser)
    row = (await get_db().execute(statement)).one_or_none()
    return cast(
        tuple[Room, RoomUser, MessengerUser, Connection, Service] | None,
        row,
    )


async def chat_member_agent_id(user_id: int, room_id: UUID) -> int | None:
    """Return the owning connection's agent for an existing personal text membership."""
    query = _chat_membership_query(user_id).where(Room.id == room_id).with_only_columns(Connection.agent_id)
    return (await get_db().execute(query.select_from(Room))).scalar_one_or_none()


async def chat_agents_with_active_rooms(
    user_id: int, agent_ids: Collection[int] | None, active_rooms: Select[tuple[UUID]],
) -> list[int]:
    """Keep activity in the same personal membership and dialogue scope as live Chat."""
    query = _chat_membership_query(user_id).with_only_columns(Connection.agent_id).where(
        Service.code != MAIL_TOOL_CODE, Room.id.in_(active_rooms),
    )
    if agent_ids is not None:
        query = query.where(Connection.agent_id.in_(agent_ids))
    return list(await get_db().scalars(query.distinct().order_by(Connection.agent_id)))


async def chat_member_candidates(room_id: UUID, users: set[int]) -> set[int]:
    """Identify possible personal recipients with one read, including native identities."""
    native = {human_external_id(user_id): user_id for user_id in users}
    rows = await get_db().execute(select(MessengerUser.galaris_user_id, MessengerUser.external_id, Service.code)
        .select_from(RoomUser).join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .join(Room, Room.id == RoomUser.room_id).join(Connection, Connection.id == Room.connection_id)
        .join(Service, Service.id == Connection.service_id)
        .where(Room.id == room_id, Room.conversation_type == "text"))
    members: set[int] = set()
    for linked_id, external_id, service_code in rows:
        if linked_id is not None and linked_id in users:
            members.add(linked_id)
        if service_code == CHAT_TOOL_CODE and external_id in native:
            members.add(native[external_id])
    return members


async def has_chat_room_access(user_id: int, room_id: UUID) -> bool:
    """Authorize Chat only through a linked canonical Messenger identity."""

    return await chat_member_agent_id(user_id, room_id) is not None


async def accessible_chat_rooms(user_id: int, room_ids: set[UUID]) -> set[UUID]:
    if not room_ids:
        return set()
    query = _chat_membership_query(user_id).where(Room.id.in_(room_ids)).with_only_columns(Room.id)
    return set(await get_db().scalars(query))


async def has_agent_chat_room_access(agent_id: int, room_id: UUID) -> bool:
    return (
        await get_db().scalar(
            select(RoomUser.room_id)
            .join(Room, Room.id == RoomUser.room_id)
            .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
            .where(
                RoomUser.room_id == room_id,
                Room.conversation_type == "text",
                MessengerUser.agent_id == agent_id,
                MessengerUser.is_ai.is_(True),
            )
        )
        is not None
    )


async def has_ai_chat_room_access(room_id: UUID, *, agent_ids: Collection[int] | None = None) -> bool:
    query = (
        select(RoomUser.room_id)
        .join(Room, Room.id == RoomUser.room_id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(
            RoomUser.room_id == room_id,
            Room.conversation_type == "text",
            MessengerUser.agent_id.is_not(None),
            MessengerUser.is_ai.is_(True),
        )
    )
    if agent_ids is not None:
        if not agent_ids:
            return False
        query = (query.join(Connection, Connection.id == Room.connection_id)
                 .join(Agent, Agent.id == Connection.agent_id)
                 .where(MessengerUser.agent_id.in_(agent_ids)))
    return await get_db().scalar(query.limit(1)) is not None


async def _room_has_expected_agent(room_id: UUID, agent_id: int) -> bool:
    ai_agent_ids = list(
        (
            await get_db().scalars(
                select(MessengerUser.agent_id)
                .join(RoomUser, RoomUser.user_id == MessengerUser.id)
                .where(RoomUser.room_id == room_id, MessengerUser.is_ai.is_(True))
            )
        ).all()
    )
    return ai_agent_ids == [agent_id]


async def _member_dto(user: MessengerUser, membership: RoomUser) -> NativeMessengerMember:
    return NativeMessengerMember(
        id=user.id,
        external_id=user.external_id,
        display_name=user.display_name or user.external_id,
        avatar_url=None,
        is_ai=user.is_ai,
        agent_id=user.agent_id,
        role=membership.role,
        joined_at=membership.joined_at,
        muted=membership.muted,
    )


def _user_avatar_url(user: User | None) -> str | None:
    return user.avatar_url if user is not None else None


async def _message_dto(
    message: Message,
    *,
    human_avatar_url: str | None = None,
    human_external_id: str | None = None,
    viewer_galaris_user_id: int | None = None,
    viewer_agent_id: int | None = None,
    memberships: dict[tuple[UUID, UUID], RoomUser] | None = None,
    interaction: NativeMessengerInteraction | None = None,
    interaction_answer: NativeInteractionAnswer | None = None,
) -> NativeMessengerMessage:
    if message.messenger_room_id is None:
        raise ValueError("A native Messenger message must belong to a canonical room.")
    sender = message.sender
    sender_dto = None
    if sender is not None:
        membership = (
            memberships.get((message.messenger_room_id, sender.id))
            if memberships is not None else await get_db().get(
                RoomUser,
                {"room_id": message.messenger_room_id, "user_id": sender.id},
            )
        )
        sender_dto = NativeMessengerMember(
            id=sender.id,
            external_id=sender.external_id,
            display_name=sender.display_name or sender.external_id,
            avatar_url=(
                human_avatar_url
                if not sender.is_ai and sender.external_id == human_external_id
                else None
            ),
            is_ai=sender.is_ai,
            agent_id=sender.agent_id,
            role=membership.role if membership is not None else "member",
            joined_at=membership.joined_at if membership is not None else None,
            muted=membership.muted if membership is not None else False,
        )
    is_mine = bool(
        sender is not None
        and (
            (
                viewer_agent_id is not None
                and sender.is_ai
                and sender.agent_id == viewer_agent_id
            )
            or (
                viewer_galaris_user_id is not None
                and not sender.is_ai
                and (
                    sender.galaris_user_id == viewer_galaris_user_id
                    or sender.external_id == human_external_id
                )
            )
        )
    )
    files = [
        NativeMessengerFile(
            id=file.id,
            uri=attachment_resource_uri(
                message.service_code or message.platform,
                message.room.external_id if message.room is not None else str(message.messenger_room_id),
                file.id,
            ),
            name=file.name,
            mime_type=file.mime_type,
            size_bytes=file.size_bytes,
            kind=file.kind,
        )
        for file in message.files
    ]
    effective_topic_id = resolve_effective_topic_id(
        message.topic_id,
        topic_overridden=message.topic_overridden,
        room_topic_id=message.room.topic_id if message.room is not None else None,
    )
    deep_submission_id = None
    if message.platform == INTERNAL_PLATFORM and message.direction == "outbound":
        raw_deep_submission = (message.metadata_ or {}).get("deep_submission")
        if isinstance(raw_deep_submission, str):
            try:
                deep_submission_id = UUID(raw_deep_submission)
            except ValueError:
                pass
    return NativeMessengerMessage(
        id=message.id,
        external_id=message.remote_message_id,
        room_id=message.messenger_room_id,
        direction=message.direction,
        text=_visible_message_text(message.text),
        resource_uris=message.resource_uris,
        deep_submission_id=deep_submission_id,
        mcp_presentations=read_presentations((message.metadata_ or {}).get(MCP_PRESENTATIONS_KEY))
        if message.platform == INTERNAL_PLATFORM and message.direction == "outbound" else [],
        topic_id=effective_topic_id,
        topic_overridden=message.topic_overridden,
        sender=sender_dto,
        reply_to=message.reply_to,
        files=files,
        status=message.status,
        created_at=message.created_at,
        is_mine=is_mine,
        interaction=interaction,
        interaction_answer=interaction_answer,
    )


@dataclass
class _RoomListProjection:
    last_messages: dict[UUID, NativeMessengerMessage] = field(default_factory=dict[UUID, NativeMessengerMessage])
    unread: dict[tuple[UUID, UUID], int] = field(default_factory=dict[tuple[UUID, UUID], int])
    expected_agents: dict[UUID, int | None] = field(default_factory=dict[UUID, int | None])
    pending_questions: dict[tuple[UUID, UUID], datetime | None] = field(default_factory=dict[tuple[UUID, UUID], datetime | None])


async def _room_list_projection(
    room_ids: list[UUID],
    viewer_memberships: Sequence[RoomUser],
    *,
    viewer_user_id: int | None,
) -> _RoomListProjection:
    """Load page projections in batches, independent of the number of rooms."""
    projection = _RoomListProjection()
    if not room_ids:
        return projection
    db = get_db()
    latest = select(Message.id).where(Message.messenger_room_id == Room.id).order_by(
        Message.created_at.desc(), Message.id.desc(),
    ).limit(1).lateral("latest_room_message")
    latest_ids = select(latest.c.id).select_from(Room).join(latest, true()).where(Room.id.in_(room_ids))
    records = list(await db.scalars(
        select(Message).where(Message.id.in_(latest_ids))
    ))
    messages = await journal.hydrate_messages(records)
    sender_keys = [(message.messenger_room_id, message.sender.id) for message in messages if message.sender is not None]
    sender_memberships: list[RoomUser] = list(await db.scalars(
        select(RoomUser).where(tuple_(RoomUser.room_id, RoomUser.user_id).in_(sender_keys))
    )) if sender_keys else []
    memberships = {
        (membership.room_id, membership.user_id): membership
        for membership in sender_memberships
    }
    answers = await message_interaction_answers(messages)
    for message in messages:
        if message.messenger_room_id is not None:
            projection.last_messages[message.messenger_room_id] = await _message_dto(
                message, memberships=memberships, interaction_answer=answers.get(message.id),
            )
    unread_rows = await db.execute(
        select(RoomUser.room_id, RoomUser.user_id, func.count(Message.id))
        .join(Message, Message.messenger_room_id == RoomUser.room_id)
        .where(
            RoomUser.room_id.in_(room_ids), Message.counts_as_unread.is_(True),
            RoomUser.archived.is_(False),
            Message.journal_position > func.coalesce(RoomUser.read_through_position, 0),
            or_(Message.sender_messenger_user_id.is_(None), Message.sender_messenger_user_id != RoomUser.user_id),
        ).group_by(RoomUser.room_id, RoomUser.user_id)
    )
    projection.unread = {(room_id, user_id): int(count) for room_id, user_id, count in unread_rows}
    agent_rows = await db.execute(
        select(RoomUser.room_id, func.count(MessengerUser.id), func.min(MessengerUser.agent_id))
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(RoomUser.room_id.in_(room_ids), MessengerUser.is_ai.is_(True))
        .group_by(RoomUser.room_id)
    )
    projection.expected_agents = {room_id: agent_id if count == 1 else None for room_id, count, agent_id in agent_rows}
    if viewer_user_id is not None:
        projection.pending_questions = await pending_room_question_deadlines(
            [(member.room_id, member.user_id) for member in viewer_memberships],
            viewer_user_id=viewer_user_id,
        )
    return projection


async def _room_dto(
    room: Room,
    membership: RoomUser | None,
    connection: Connection,
    tool: Service,
    agent: Agent,
    *,
    include_members: bool,
    viewer_user_id: int | None = None,
    projection: _RoomListProjection | None = None,
    transport_active: bool | None = None,
) -> NativeMessengerRoom:
    is_internal = tool.code == CHAT_TOOL_CODE
    members: list[NativeMessengerMember] = []
    if include_members:
        member_filter = RoomUser.room_id == room.id
        if is_internal and membership is not None:
            member_filter = and_(
                member_filter,
                or_(
                    RoomUser.user_id == membership.user_id,
                    and_(
                        MessengerUser.is_ai.is_(True),
                        MessengerUser.agent_id == connection.agent_id,
                    ),
                ),
            )
        rows = (
            await get_db().execute(
                select(MessengerUser, RoomUser)
                .join(RoomUser, RoomUser.user_id == MessengerUser.id)
                .where(member_filter)
                .order_by(RoomUser.joined_at, MessengerUser.display_name)
            )
        ).all()
        await enrich_messenger_users([user for user, _relation in rows])
        members = [await _member_dto(user, relation) for user, relation in rows]
    if projection is None:
        projection = await _room_list_projection(
            [room.id], [membership] if membership is not None else [], viewer_user_id=viewer_user_id,
        )
    last_message_dto = projection.last_messages.get(room.id)
    if transport_active is None:
        transport_active = connection.active and (
            not is_internal or await is_messenger_connection_active(connection.id)
        )
    writable = bool(
        is_internal
        and membership is not None
        and membership.role == "owner"
        and transport_active
        and projection.expected_agents.get(room.id) == connection.agent_id
    )
    member_key = (room.id, membership.user_id) if membership is not None else None
    source = _tool_source(tool)
    messenger_kind = kind_for_tool(tool) or source
    messenger_spec = get_spec(messenger_kind)
    messenger_label = (
        messenger_spec.label
        if messenger_spec is not None and messenger_spec.label
        else tool.label
    )
    agent_name = " ".join(
        part for part in (agent.first_name, agent.last_name) if part
    ).strip() or agent.code
    room_label = room.label
    if membership is not None and membership.custom_label:
        room_label = membership.custom_label
    return NativeMessengerRoom(
        id=room.id,
        external_id=room.external_id,
        label=room_label,
        kind=room.kind,
        conversation_type=room.conversation_type,
        topic_id=room.topic_id,
        connection_id=room.connection_id,
        agent_id=connection.agent_id,
        agent_name=agent_name,
        agent_active=writable,
        source=None if is_internal else source,
        messenger_label=messenger_label,
        messenger_active=bool(
            transport_active and is_kind_enabled(messenger_kind)
        ),
        writable=writable,
        role=membership.role if membership is not None else "viewer",
        muted=membership.muted if membership is not None else False,
        unread_count=projection.unread.get(member_key, 0) if member_key is not None else 0,
        pending_question_until=projection.pending_questions.get(member_key) if member_key is not None else None,
        pending_question_without_deadline=(member_key is not None and member_key in projection.pending_questions
                                           and projection.pending_questions[member_key] is None),
        show_last_message=(
            membership.show_last_message if membership is not None else True
        ),
        archived=membership.archived if membership is not None else False,
        last_message=last_message_dto,
        members=members,
    )


async def count_chat_unread(user_id: int) -> int:
    """Return the unread total for unarchived internal text Chat rooms."""

    return int(
        await get_db().scalar(
            select(func.count(func.distinct(Message.id)))
            .select_from(RoomUser)
            .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
            .join(Message, Message.messenger_room_id == RoomUser.room_id)
            .join(Room, Room.id == RoomUser.room_id)
            .join(Connection, Connection.id == Room.connection_id)
            .join(Service, Service.id == Connection.service_id)
            .where(
                MessengerUser.galaris_user_id == user_id,
                RoomUser.archived.is_(False),
                Room.conversation_type == "text",
                Service.code == CHAT_TOOL_CODE,
                Message.counts_as_unread.is_(True),
                Message.journal_position
                > func.coalesce(RoomUser.read_through_position, 0),
                or_(
                    Message.sender_messenger_user_id.is_(None),
                    Message.sender_messenger_user_id != RoomUser.user_id,
                ),
            )
        )
        or 0
    )


async def list_internal_rooms(
    user_id: int, *, page: int = 1, page_size: int = 50, search: str = ""
) -> NativeMessengerRoomPage:
    filters = [
        Service.code == CHAT_TOOL_CODE,
        Room.kind == "direct",
        MessengerUser.external_id == human_external_id(user_id),
        RoomUser.role == "owner",
    ]
    if search.strip():
        filters.append(
            func.coalesce(RoomUser.custom_label, Room.label).ilike(
                f"%{search.strip()[:200]}%"
            )
        )
    base = (
        select(Room, RoomUser, Connection, Service, Agent, messenger_connection_active())
        .join(Connection, Connection.id == Room.connection_id)
        .join(Service, Service.id == Connection.service_id)
        .join(Agent, Agent.id == Connection.agent_id)
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(*filters)
    )
    total = int(
        await get_db().scalar(
            select(func.count()).select_from(base.subquery())
        )
        or 0
    )
    rows = (
        await get_db().execute(
            base.order_by(Room.updated_at.desc(), Room.id.desc())
            .offset((page - 1) * page_size)
            .limit(page_size)
        )
    ).all()
    projection = await _room_list_projection(
        [row[0].id for row in rows], [row[1] for row in rows], viewer_user_id=user_id,
    )
    return NativeMessengerRoomPage(
        items=[
            await _room_dto(
                room, membership, connection, tool, agent, include_members=False,
                projection=projection, transport_active=transport_active,
            )
            for room, membership, connection, tool, agent, transport_active in rows
        ],
        total=total,
        page=page,
        page_size=page_size,
    )


async def get_internal_room(user_id: int, room_id: UUID) -> NativeMessengerRoom | None:
    membership = await room_membership(user_id, room_id)
    if membership is None:
        return None
    room, relation, _identity, connection = membership
    tool = await get_db().get(Service, connection.service_id)
    agent = await get_db().get(Agent, connection.agent_id)
    if tool is None or agent is None:
        return None
    return await _room_dto(
        room, relation, connection, tool, agent, include_members=True, viewer_user_id=user_id,
    )


def _chat_room_rows(
    user_id: int, agent_id: int | None, agent_ids: Collection[int] | None,
) -> Select[tuple[Room, RoomUser, Connection, Service, Agent, bool]]:
    identity_filter = (
        and_(
            MessengerUser.agent_id == agent_id,
            MessengerUser.is_ai.is_(True),
        )
        if agent_id is not None
        else or_(
            MessengerUser.galaris_user_id == user_id,
            and_(
                Service.code == CHAT_TOOL_CODE,
                MessengerUser.external_id == human_external_id(user_id),
            ),
        )
    )
    base = (
        select(Room, RoomUser, Connection, Service, Agent, messenger_connection_active())
        .join(Connection, Connection.id == Room.connection_id)
        .join(Service, Service.id == Connection.service_id)
        .join(Agent, Agent.id == Connection.agent_id)
        .join(RoomUser, RoomUser.room_id == Room.id)
        .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
        .where(
            identity_filter,
            Service.code != MAIL_TOOL_CODE,
            Room.conversation_type == "text",
        )
    )
    if agent_ids is not None:
        base = base.where(Agent.id.in_(agent_ids))
    return base


def _chat_participant_value() -> ColumnElement[str]:
    return sql_cast(case(
        (MessengerUser.agent_id.is_not(None), func.concat("agent:", MessengerUser.agent_id)),
        (MessengerUser.galaris_user_id.is_not(None), func.concat("user:", MessengerUser.galaris_user_id)),
        else_=func.concat("member:", MessengerUser.id),
    ), String)


async def search_chat_participants(
    user_id: int, *, agent_id: int | None, agent_ids: Collection[int] | None, search: str,
) -> list[ChatParticipant]:
    """Suggest counterparties across authorized history, independently of room pagination."""
    rooms = _chat_room_rows(user_id, agent_id, agent_ids).with_only_columns(
        Room.id.label("room_id"), RoomUser.user_id.label("viewer"), Agent.id.label("agent_id"),
        func.coalesce(
            func.nullif(func.trim(func.concat_ws(" ", Agent.first_name, Agent.last_name)), ""), Agent.code,
        ).label("agent_name"),
    ).subquery()
    members = select(
        _chat_participant_value().label("value"),
        MessengerUser.display_name.label("label"),
    ).select_from(rooms).join(RoomUser, RoomUser.room_id == rooms.c.room_id).join(
        MessengerUser, MessengerUser.id == RoomUser.user_id,
    ).where(RoomUser.user_id != rooms.c.viewer, MessengerUser.display_name != "")
    owners = select(
        func.concat("agent:", rooms.c.agent_id).label("value"), rooms.c.agent_name.label("label"),
    )
    if agent_id is not None:
        owners = owners.where(rooms.c.agent_id != agent_id)
        members = members.where(MessengerUser.agent_id.is_distinct_from(agent_id))
    else:
        members = members.where(MessengerUser.galaris_user_id.is_distinct_from(user_id))
    candidates = owners.union_all(members).subquery()
    label = func.min(candidates.c.label).label("label")
    query = select(candidates.c.value, label).group_by(candidates.c.value)
    if search.strip():
        query = query.where(func.lower(candidates.c.label).contains(search.strip().lower(), autoescape=True))
    rows = await get_db().execute(query.order_by(func.lower(label), candidates.c.value).limit(50))
    return [ChatParticipant(value=str(value), label=str(name)) for value, name in rows]


async def list_chat_rooms(
    user_id: int,
    *,
    agent_id: int | None = None,
    agent_ids: Collection[int] | None = None,
    page: int = 1,
    page_size: int = 50,
    search: str = "",
    include_external: bool = True,
    include_archived: bool = False,
    recent_days: int | None = None,
    unread_only: bool = False,
    participant: str | None = None,
) -> NativeMessengerRoomPage:
    """List canonical rooms belonging to one linked Galaris identity."""
    base = _chat_room_rows(user_id, agent_id, agent_ids)
    if participant is not None:
        member = aliased(RoomUser)
        counterpart = select(member.user_id).join(
            MessengerUser, MessengerUser.id == member.user_id,
        ).where(
            member.room_id == Room.id, member.user_id != RoomUser.user_id,
            _chat_participant_value() == participant,
        ).correlate(Room, RoomUser)
        if agent_id is not None:
            counterpart = counterpart.where(MessengerUser.agent_id.is_distinct_from(agent_id))
        else:
            counterpart = counterpart.where(MessengerUser.galaris_user_id.is_distinct_from(user_id))
        owner_matches = func.concat("agent:", sql_cast(Agent.id, String)) == participant
        if agent_id is not None:
            owner_matches = and_(Agent.id != agent_id, owner_matches)
        base = base.where(or_(owner_matches, counterpart.exists()))
    if search.strip():
        base = base.where(
            func.coalesce(RoomUser.custom_label, Room.label).ilike(
                f"%{search.strip()[:200]}%"
            )
        )
    if not include_external:
        base = base.where(Service.code == CHAT_TOOL_CODE)
    if not include_archived or unread_only:
        base = base.where(RoomUser.archived.is_(False))
    if unread_only:
        base = base.where(
            Service.code == CHAT_TOOL_CODE,
            select(Message.id).where(
                Message.messenger_room_id == Room.id,
                Message.counts_as_unread.is_(True),
                Message.journal_position > func.coalesce(RoomUser.read_through_position, 0),
                or_(Message.sender_messenger_user_id.is_(None), Message.sender_messenger_user_id != RoomUser.user_id),
            ).correlate(Room, RoomUser).exists()
        )
    last_message_at = (
        select(func.max(Message.created_at))
        .where(Message.messenger_room_id == Room.id)
        .correlate(Room)
        .scalar_subquery()
    )
    if recent_days is not None:
        base = base.where(
            last_message_at >= datetime.now(timezone.utc) - timedelta(days=recent_days)
        )
    total = int(
        await get_db().scalar(select(func.count()).select_from(base.subquery())) or 0
    )
    rows = (
        await get_db().execute(
            base.order_by(
                last_message_at.desc() if recent_days is not None else Room.updated_at.desc(),
                Room.id.desc(),
            )
            .offset((page - 1) * page_size)
            .limit(page_size)
        )
    ).all()
    items: list[NativeMessengerRoom] = []
    projection = await _room_list_projection(
        [row[0].id for row in rows], [row[1] for row in rows],
        viewer_user_id=user_id if agent_id is None else None,
    )
    provider_rooms_by_connection: dict[int, list[UUID]] = {}
    for room, membership, connection, tool, agent, transport_active in rows:
        items.append(
            await _room_dto(
                room,
                membership,
                connection,
                tool,
                agent,
                include_members=False,
                projection=projection, transport_active=transport_active,
            )
        )
        if not membership.archived and connection.active and tool.code != CHAT_TOOL_CODE:
            provider_rooms_by_connection.setdefault(connection.id, []).append(room.id)

    provider_unread_counts: dict[str, int] = {}
    provider_slots = asyncio.Semaphore(4)

    async def refresh_provider(connection_id: int, room_ids: list[UUID]) -> None:
        # Each concurrent root owns its contextual session; never share the request's.
        async with provider_slots, get_db_session():
            await refresh_provider_counts(connection_id, room_ids)

    async def refresh_provider_counts(connection_id: int, room_ids: list[UUID]) -> None:
        messenger = None
        try:
            async with asyncio.timeout(2):
                messenger = await get_messenger(connection_id)
                if messenger.supports(Capability.UNREAD):
                    provider_unread_counts.update(
                        await messenger.unread_counts(room_ids)
                    )
        except Exception as exc:
            logger.warning(
                "Provider unread count refresh failed: connection={} error_type={}",
                connection_id,
                type(exc).__name__,
            )
        finally:
            if messenger is not None:
                try:
                    async with asyncio.timeout(2):
                        await messenger.close()
                except Exception as exc:
                    logger.warning(
                        "Provider unread client close failed: connection={} error_type={}",
                        connection_id,
                        type(exc).__name__,
                    )
    try:
        async with asyncio.timeout(8):
            await asyncio.gather(*(
                refresh_provider(connection_id, room_ids)
                for connection_id, room_ids in provider_rooms_by_connection.items()
            ))
    except TimeoutError:
        logger.warning("Provider unread refresh exceeded its deadline; returning local counts")
    if provider_unread_counts:
        items = [
            item.model_copy(
                update={
                    "unread_count": max(
                        item.unread_count,
                        provider_unread_counts.get(str(item.id), 0),
                    )
                }
            ) if not item.archived else item
            for item in items
        ]
    return NativeMessengerRoomPage(
        items=items,
        total=total,
        page=page,
        page_size=page_size,
    )


async def get_chat_room(user_id: int, room_id: UUID) -> NativeMessengerRoom | None:
    row = await chat_room_membership(user_id, room_id)
    if row is None:
        return None
    room, membership, _identity, connection, tool = row
    agent = await get_db().get(Agent, connection.agent_id)
    if agent is None:
        return None
    return await _room_dto(
        room,
        membership,
        connection,
        tool,
        agent,
        include_members=True,
        viewer_user_id=user_id,
    )


async def get_agent_chat_room(
    agent_id: int,
    room_id: UUID,
) -> NativeMessengerRoom | None:
    row = (
        await get_db().execute(
            select(Room, RoomUser, Connection, Service)
            .join(Connection, Connection.id == Room.connection_id)
            .join(Service, Service.id == Connection.service_id)
            .join(RoomUser, RoomUser.room_id == Room.id)
            .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
            .where(
                Room.id == room_id,
                Room.conversation_type == "text",
                MessengerUser.agent_id == agent_id,
                MessengerUser.is_ai.is_(True),
            )
        )
    ).one_or_none()
    if row is None:
        return None
    room, membership, connection, tool = row
    agent = await get_db().get(Agent, connection.agent_id)
    if agent is None:
        return None
    return await _room_dto(
        room,
        membership,
        connection,
        tool,
        agent,
        include_members=True,
    )


async def _synchronize_nextcloud_room_history_page(
    room_id: UUID,
    *,
    limit: int,
    cursor: str | None,
) -> HistoryPage[Message] | None:
    """Import one Talk history slice selected by the UI scroll cursor."""

    row = (
        await get_db().execute(
            select(Room, Connection, Service)
            .join(Connection, Connection.id == Room.connection_id)
            .join(Service, Service.id == Connection.service_id)
            .where(Room.id == room_id)
        )
    ).one_or_none()
    if row is None:
        return None
    room, connection, tool = row
    if _tool_source(tool) != "nextcloud_talk" or not connection.active:
        return None

    lock = _nextcloud_history_sync_locks.setdefault(room_id, asyncio.Lock())
    async with lock:
        messenger = None
        try:
            messenger = await get_messenger(connection.id)
            page = await messenger.history_page(
                room.id,
                limit=limit,
                cursor=cursor,
            )
            logger.info(
                "Nextcloud history page synchronized: room={} connection={} "
                "messages={} has_more={}",
                room_id,
                connection.id,
                len(page.messages),
                page.has_more,
            )
            return page
        except Exception as exc:
            logger.warning(
                "Nextcloud history synchronization failed: room={} connection={} "
                "error_type={}",
                room_id,
                connection.id,
                type(exc).__name__,
            )
            return None
        finally:
            if messenger is not None:
                await messenger.close()


async def list_chat_messages(
    user_id: int,
    room_id: UUID,
    *,
    agent_id: int | None = None,
    page: int = 1,
    page_size: int = 50,
    history_cursor: str | None = None,
) -> NativeMessengerMessagePage | None:
    if not (
        await has_agent_chat_room_access(agent_id, room_id)
        if agent_id is not None
        else await has_chat_room_access(user_id, room_id)
    ):
        return None
    provider_page = (
        await _synchronize_nextcloud_room_history_page(
            room_id,
            limit=page_size,
            cursor=history_cursor,
        )
        if page == 1 or history_cursor is not None
        else None
    )
    visible_message = Message.metadata_[
        CONVERSATION_OUTPUT_PENDING_METADATA_KEY
    ].as_boolean().is_not(True)
    total = int(
        await get_db().scalar(
            select(func.count(Message.id)).where(
                Message.messenger_room_id == room_id,
                visible_message,
            )
        )
        or 0
    )
    if provider_page is not None and history_cursor is not None:
        hydrated = [
            message
            for message in provider_page.messages
            if message.metadata_.get(CONVERSATION_OUTPUT_PENDING_METADATA_KEY) is not True
        ]
    else:
        rows = list(
            (
                await get_db().scalars(
                    select(Message)
                    .where(
                        Message.messenger_room_id == room_id,
                        visible_message,
                    )
                    .order_by(Message.created_at.desc(), Message.id.desc())
                    .offset((page - 1) * page_size)
                    .limit(page_size)
                )
            ).all()
        )
        rows.reverse()
        hydrated = await journal.hydrate_messages(rows)
    actor = await get_db().get(User, user_id)
    avatar_url = _user_avatar_url(actor)
    choices = await message_interactions(
        hydrated, viewer_user_id=user_id if agent_id is None else None,
    )
    answers = await message_interaction_answers(hydrated)
    return NativeMessengerMessagePage(
        items=[
            await _message_dto(
                message,
                human_avatar_url=avatar_url,
                human_external_id=(
                    message.sender.external_id
                    if message.sender is not None
                    and (
                        message.sender.galaris_user_id == user_id
                        or (
                            message.platform == INTERNAL_PLATFORM
                            and message.sender.external_id == human_external_id(user_id)
                        )
                    )
                    else None
                ),
                viewer_galaris_user_id=(user_id if agent_id is None else None),
                viewer_agent_id=agent_id,
                interaction=choices.get(message.id),
                interaction_answer=answers.get(message.id),
            )
            for message in hydrated
        ],
        total=total,
        page=page,
        page_size=page_size,
        provider_history=provider_page is not None,
        history_has_more=provider_page.has_more if provider_page is not None else False,
        history_next_cursor=(
            provider_page.next_cursor if provider_page is not None else None
        ),
    )


async def list_chat_message_agent_ids(
    user_id: int,
    room_id: UUID,
    *,
    agent_id: int | None = None,
) -> list[int] | None:
    """Return the linked agents that actually authored messages in a Chat room."""

    allowed = (
        await has_agent_chat_room_access(agent_id, room_id)
        if agent_id is not None
        else await has_chat_room_access(user_id, room_id)
    )
    if not allowed:
        return None
    users = list(
        (
            await get_db().scalars(
                select(MessengerUser)
                .join(RoomUser, RoomUser.user_id == MessengerUser.id)
                .where(RoomUser.room_id == room_id)
            )
        ).all()
    )
    await enrich_messenger_users(users)
    authored_external_ids = set(
        (
            await get_db().scalars(
                select(
                    case(
                        (Message.direction == "inbound", Message.user_id),
                        else_=Message.metadata_["sender_id"].as_string(),
                    )
                )
                .where(Message.messenger_room_id == room_id)
                .distinct()
            )
        ).all()
    )
    return sorted(
        {
            user.agent_id
            for user in users
            if user.external_id in authored_external_ids
            and user.is_ai
            and user.agent_id is not None
        }
    )


async def get_chat_message(
    user_id: int,
    room_id: UUID,
    message_id: UUID,
    *,
    agent_id: int | None = None,
) -> NativeMessengerMessage | None:
    """Return one exact Chat-visible message without scanning paginated history."""

    allowed = (
        await has_agent_chat_room_access(agent_id, room_id)
        if agent_id is not None
        else await has_chat_room_access(user_id, room_id)
    )
    if not allowed:
        return None
    row = await get_db().scalar(
        select(Message).where(
            Message.id == message_id,
            Message.messenger_room_id == room_id,
        )
    )
    if row is None:
        return None
    message = (await journal.hydrate_messages([row]))[0]
    actor = await get_db().get(User, user_id)
    avatar_url = _user_avatar_url(actor)
    choices = await message_interactions(
        [message], viewer_user_id=user_id if agent_id is None else None,
    )
    answers = await message_interaction_answers([message])
    return await _message_dto(
        message,
        human_avatar_url=avatar_url,
        human_external_id=(
            message.sender.external_id
            if message.sender is not None
            and (
                message.sender.galaris_user_id == user_id
                or (
                    message.platform == INTERNAL_PLATFORM
                    and message.sender.external_id == human_external_id(user_id)
                )
            )
            else None
        ),
        viewer_galaris_user_id=(user_id if agent_id is None else None),
        viewer_agent_id=agent_id,
        interaction=choices.get(message.id),
        interaction_answer=answers.get(message.id),
    )


async def reassign_chat_message_topic(
    room_id: UUID,
    message_id: UUID,
    topic_id: UUID,
    *,
    include_following_same_topic: bool = False,
) -> int | None:
    """Manually reassign one message, optionally including later peers.

    The extended scope follows the canonical Chat ordering and only selects
    later messages from the same room that still carry the anchor's original
    Topic. Intervening messages assigned to another Topic are left untouched.
    """

    message = await get_db().scalar(
        select(Message)
        .where(
            Message.id == message_id,
            Message.messenger_room_id == room_id,
        )
        .with_for_update()
    )
    if message is None:
        return None
    room_topic_id = await get_db().scalar(
        select(Room.topic_id).where(Room.id == room_id)
    )
    previous_topic_id = resolve_effective_topic_id(
        message.topic_id,
        topic_overridden=message.topic_overridden,
        room_topic_id=room_topic_id,
    )
    if message.topic_overridden and message.topic_id == topic_id:
        return 0

    message_ids = [message.id]
    if include_following_same_topic:
        effective_topic = case(
            (Message.topic_overridden.is_(True), Message.topic_id),
            else_=func.coalesce(room_topic_id, Message.topic_id),
        )
        message_ids = list(
            (
                await get_db().scalars(
                    select(Message.id)
                    .where(
                        Message.messenger_room_id == room_id,
                        effective_topic == previous_topic_id,
                        or_(
                            Message.created_at > message.created_at,
                            and_(
                                Message.created_at == message.created_at,
                                Message.id >= message.id,
                            ),
                        ),
                    )
                    .order_by(Message.created_at, Message.id)
                    .with_for_update()
                )
            ).all()
        )

    await get_db().execute(
        update(Message)
        .where(Message.id.in_(message_ids))
        .values(topic_id=topic_id, topic_overridden=True)
    )
    await get_db().commit()
    return len(message_ids)


async def chat_file_access(
    user_id: int,
    room_id: UUID,
    file_id: UUID,
    *,
    agent_id: int | None = None,
) -> NativeMessengerFileAccess | None:
    allowed = (
        await has_agent_chat_room_access(agent_id, room_id)
        if agent_id is not None
        else await has_chat_room_access(user_id, room_id)
    )
    if not allowed:
        return None
    row = (
        await get_db().execute(
            select(File, Message)
            .join(Attachment, Attachment.file_id == File.id)
            .join(Message, Message.id == Attachment.message_id)
            .where(
                File.id == file_id,
                Message.messenger_room_id == room_id,
            )
        )
    ).one_or_none()
    if row is None:
        return None
    file, message = row
    await journal.hydrate_file_names([file])
    return NativeMessengerFileAccess(
        id=file.id,
        room_id=room_id,
        connection_id=message.connection_id,
        name=file.name,
        mime_type=file.mime_type,
        size_bytes=file.size_bytes,
        kind=file.kind,
    )


async def rename_internal_file(user_id: int, room_id: UUID, file_id: UUID, name: str) -> NativeMessengerFileAccess | None:
    """Rename metadata in a writable internal room without replacing its bytes."""
    if await get_internal_room(user_id, room_id) is None:
        return None
    access = await chat_file_access(user_id, room_id, file_id)
    if access is None:
        return None
    await rename_stored_file(file_id, name)
    await get_db().commit()
    return await chat_file_access(user_id, room_id, file_id)


async def fetch_chat_file_bytes(
    user_id: int,
    room_id: UUID,
    file_id: UUID,
    *,
    agent_id: int | None = None,
) -> tuple[NativeMessengerFileAccess, bytes] | None:
    access = await chat_file_access(
        user_id,
        room_id,
        file_id,
        agent_id=agent_id,
    )
    if access is None:
        return None
    file = await get_db().get(File, file_id)
    if file is None:
        return None
    messenger = await get_messenger(access.connection_id)
    return access, await fetch_bytes(messenger, file)


async def list_internal_messages(
    user_id: int,
    room_id: UUID,
    *,
    page: int = 1,
    page_size: int = 50,
) -> NativeMessengerMessagePage | None:
    if await room_membership(user_id, room_id) is None:
        return None
    total = int(
        await get_db().scalar(
            select(func.count(Message.id)).where(Message.messenger_room_id == room_id)
        )
        or 0
    )
    rows = list(
        (
            await get_db().scalars(
                select(Message)
                .where(Message.messenger_room_id == room_id)
                .order_by(Message.created_at.desc(), Message.id.desc())
                .offset((page - 1) * page_size)
                .limit(page_size)
            )
        ).all()
    )
    rows.reverse()
    hydrated = await journal.hydrate_messages(rows)
    actor = await get_db().get(User, user_id)
    human_avatar_url = _user_avatar_url(actor)
    answers = await message_interaction_answers(hydrated)
    return NativeMessengerMessagePage(
        items=[
            await _message_dto(
                message,
                human_avatar_url=human_avatar_url,
                human_external_id=human_external_id(user_id),
                viewer_galaris_user_id=user_id,
                interaction_answer=answers.get(message.id),
            )
            for message in hydrated
        ],
        total=total,
        page=page,
        page_size=page_size,
    )


async def _mark_room_read(
    relation: RoomUser,
    room_id: UUID,
    message_id: UUID | None,
) -> tuple[bool, str | None]:
    message = (
        await get_db().scalar(
            select(Message)
            .where(Message.messenger_room_id == room_id)
            .order_by(Message.journal_position.desc())
            .limit(1)
        )
        if message_id is None
        else await get_db().scalar(
            select(Message).where(
                Message.id == message_id,
                Message.messenger_room_id == room_id,
            )
        )
    )
    if message_id is not None and message is None:
        return False, None
    if message is not None and (
        relation.read_through_position is None
        or message.journal_position > relation.read_through_position
    ):
        relation.read_through_position = message.journal_position
        relation.last_read_message_id = message.id
    await get_db().commit()
    return True, message.remote_message_id if message is not None else None


async def mark_chat_room_read(
    user_id: int, room_id: UUID, message_id: UUID | None = None
) -> bool:
    membership = await chat_room_membership(user_id, room_id, lock=True)
    if membership is None:
        return False
    room, relation, _identity, connection, tool = membership
    marked, provider_message_id = await _mark_room_read(
        relation,
        room_id,
        message_id,
    )
    if not marked:
        return False
    if tool.code == CHAT_TOOL_CODE or provider_message_id is None:
        return True
    await _send_read_marker(connection.id, room.id, provider_message_id)
    return True


async def relay_chat_read_marker(
    user_id: int, role_id: int | None, room_id: UUID, message_id: UUID,
) -> None:
    """Deliver only the latest committed personal cursor to its external service."""
    from core.authorize import check_privilege

    async with get_db_session() as db:
        user = await db.get(User, user_id)
        if not await check_privilege(user, "CHAT_ACCESS", db, role_id=role_id):
            return
        # A notice never supplies an account or provider identifier. A different
        # identity, disconnected channel or newer marker supersedes this work.
        current = (await db.execute(
            select(Connection.id, Message.remote_message_id)
            .select_from(Room)
            .join(Connection, Connection.id == Room.connection_id)
            .join(Agent, Agent.id == Connection.agent_id)
            .join(Service, Service.id == Connection.service_id)
            .join(RoomUser, RoomUser.room_id == Room.id)
            .join(MessengerUser, MessengerUser.id == RoomUser.user_id)
            .join(Message, Message.id == RoomUser.last_read_message_id)
            .where(
                Room.id == room_id, Room.conversation_type == "text", Room.deleted_at.is_(None),
                Connection.active.is_(True), Service.code != CHAT_TOOL_CODE, Agent.deleted_at.is_(None),
                MessengerUser.galaris_user_id == user_id, MessengerUser.service_id == Service.id,
                MessengerUser.deleted_at.is_(None), MessengerUser.is_ai.is_(False),
                Message.id == message_id, Message.deleted_at.is_(None),
                Message.messenger_room_id == room_id, Message.connection_id == Connection.id,
                or_(Message.service_id.is_(None), Message.service_id == Service.id),
                Message.metadata_[CONVERSATION_OUTPUT_PENDING_METADATA_KEY].astext.is_distinct_from("true"),
                Message.journal_position == RoomUser.read_through_position,
            )
        )).one_or_none()
        if current is not None:
            await _send_read_marker(current[0], room_id, current[1])


async def _send_read_marker(connection_id: int, room_id: UUID, provider_message_id: str) -> None:
    messenger = None
    try:
        messenger = await get_messenger(connection_id)
        if messenger.supports(Capability.UNREAD):
            await messenger.mark_read(room_id, provider_message_id)
    except Exception as exc:
        logger.warning(
            "Provider read marker failed: room={} connection={} error_type={}",
            room_id,
            connection_id,
            type(exc).__name__,
        )
    finally:
        if messenger is not None:
            try:
                await messenger.close()
            except Exception as exc:
                logger.warning(
                    "Provider read marker client close failed: connection={} error_type={}",
                    connection_id,
                    type(exc).__name__,
                )


async def mark_internal_room_read(
    user_id: int, room_id: UUID, message_id: UUID | None = None
) -> bool:
    membership = await room_membership(user_id, room_id, lock=True)
    if membership is None:
        return False
    marked, _provider_message_id = await _mark_room_read(
        membership[1],
        room_id,
        message_id,
    )
    return marked


async def set_internal_room_muted(user_id: int, room_id: UUID, muted: bool) -> bool:
    membership = await room_membership(user_id, room_id, lock=True)
    if membership is None:
        return False
    membership[1].muted = muted
    await get_db().commit()
    return True


async def set_chat_room_muted(user_id: int, room_id: UUID, muted: bool) -> bool:
    """Set the local notification preference for any visible Chat room."""

    membership = await chat_room_membership(user_id, room_id, lock=True)
    if membership is None:
        return False
    membership[1].muted = muted
    await get_db().commit()
    return True


async def set_chat_room_archived(
    user_id: int,
    room_id: UUID,
    archived: bool,
) -> NativeMessengerRoom | None:
    """Set the authenticated member's local archive preference."""

    membership = await chat_room_membership(user_id, room_id, lock=True)
    if membership is None:
        return None
    membership[1].archived = archived
    await get_db().commit()
    return await get_chat_room(user_id, room_id)


async def update_chat_room_preferences(
    user_id: int,
    room_id: UUID,
    *,
    label: str,
    show_last_message: bool,
) -> NativeMessengerRoom | None:
    """Update the authenticated member's local presentation of any Chat room."""

    membership = await chat_room_membership(user_id, room_id, lock=True)
    if membership is None:
        return None
    normalized_label = label.strip()[:500]
    if not normalized_label:
        raise ValueError("A room label is required.")
    membership[1].custom_label = normalized_label
    membership[1].show_last_message = show_last_message
    await get_db().commit()
    return await get_chat_room(user_id, room_id)


async def update_chat_room_topic(
    user_id: int,
    room_id: UUID,
    *,
    topic_id: UUID | None,
) -> NativeMessengerRoom | None:
    """Set the canonical default Topic shared by every member of a Chat room."""

    membership = await chat_room_membership(user_id, room_id, lock=True)
    if membership is None:
        return None
    membership[0].topic_id = topic_id
    await get_db().commit()
    return await get_chat_room(user_id, room_id)


async def touch_chat_room(room_id: UUID) -> None:
    await get_db().execute(
        update(Room)
        .where(Room.id == room_id)
        .values(updated_at=datetime.now(timezone.utc))
    )


async def live_internal_file_ids() -> set[UUID]:
    return set(
        (
            await get_db().scalars(
                select(File.id)
                .join(Connection, Connection.id == File.connection_id)
                .join(Service, Service.id == Connection.service_id)
                .where(Service.code == CHAT_TOOL_CODE)
            )
        ).all()
    )


async def publish_internal_message(
    *,
    user_id: int,
    room_id: UUID,
    client_message_id: UUID,
    text: str,
    topic_id: UUID | None = None,
    reply_to_message_id: UUID | None = None,
    attachments: list[ObservedMessengerFile] | None = None,
    resource_uris: list[str] | None = None,
    reasoning_effort_override: str | None = None,
    work_requested: bool = False,
    displayed_document_id: UUID | None = None,
    repository_context: dict[str, str | None] | None = None,
    document_focus: DocumentFocus | None = None,
    process_editor_context: ProcessEditorContext | None = None,
    editor_tool_surface: EditorToolSurface | None = None,
    project_task_id: int | None = None,
    language: str | None = None,
    desktop_screen_session: UUID | None = None,
    release_request_transaction: bool = False,
    text_format: ComposerTextFormat | None = None,
    expected_deep: bool | None = None,
) -> NativeMessengerMessage | None:
    # Admission runs in its own durable database session and locks the canonical
    # room while attaching the message to a ConversationRound. Keeping a lock in
    # the HTTP session here would make that nested admission wait on itself.
    membership = await room_membership(user_id, room_id)
    if membership is None:
        return None
    room, _relation, human, connection = membership
    scope = await internal_connection(connection.id)
    if (
        scope is None
        or not scope.active
        or not await _room_has_expected_agent(room.id, connection.agent_id)
    ):
        raise PermissionError("The room agent is unavailable.")
    reply_to: str | None = None
    if reply_to_message_id is not None:
        reply_to = await get_db().scalar(
            select(Message.remote_message_id).where(
                Message.id == reply_to_message_id,
                Message.messenger_room_id == room.id,
            )
        )
        if reply_to is None:
            raise LookupError("The replied-to message is inaccessible.")
    agent_identity = await get_db().scalar(
        select(MessengerUser).where(
            MessengerUser.service_id == scope.service_id,
            MessengerUser.agent_id == scope.agent_id,
        )
    )
    if agent_identity is None:
        agent = await get_db().get(Agent, scope.agent_id)
        if agent is None:
            raise LookupError("The room agent no longer exists.")
        agent_identity_id = await _ensure_agent(scope.service_id, agent)
        agent_identity = await get_db().get(MessengerUser, agent_identity_id)
    assert agent_identity is not None
    observation = ObservedMessengerMessage(
        id=str(client_message_id),
        platform=INTERNAL_PLATFORM,
        service_id=scope.service_id,
        sender=ObservedMessengerUser(
            id=human.external_id,
            display_name=human.display_name,
            is_ai=False,
            connection_id=connection.id,
            service_id=scope.service_id,
        ),
        recipient=ObservedMessengerUser(
            id=agent_identity.external_id,
            display_name=agent_identity.display_name,
            agent_id=scope.agent_id,
            is_ai=True,
            connection_id=connection.id,
            service_id=scope.service_id,
        ),
        room=ObservedMessengerRoom(
            id=room.external_id,
            local_id=room.id,
            label=room.label,
            kind=cast(Literal["direct", "group"], room.kind),
            conversation_type="text",
            connection_id=connection.id,
            service_id=scope.service_id,
        ),
        text=text,
        attachments=list(attachments or []),
        topic_id=topic_id,
        topic_overridden=topic_id is not None,
        reply_to=reply_to,
        # Internal messages have no remote provider clock. Let the journal stamp their
        # exact receipt time instead of truncating causally ordered messages to one second.
        time=0,
    )
    from .inbound import dispatch_incoming

    direct_work_requested = work_requested or reasoning_effort_override is not None
    metadata: dict[str, object] = {}
    if text_format is not None:
        metadata[COMPOSER_TEXT_FORMAT_KEY] = text_format
    if expected_deep is not None:
        metadata[CHAT_EXPECTED_DEEP_KEY] = expected_deep
    if desktop_screen_session is not None:
        metadata[CHAT_SCREEN_SOURCE_KEY] = str(desktop_screen_session)
    if resource_uris:
        metadata["resource_uris"] = list(dict.fromkeys(resource_uris))
    if repository_context is not None:
        metadata["repository_context"] = repository_context
    if language:
        metadata["language"] = normalize_language(language)
    if displayed_document_id is not None:
        metadata[DISPLAYED_DOCUMENT_METADATA_KEY] = f"document://{displayed_document_id}"
        if document_focus is not None:
            metadata["document_focus"] = document_focus.model_dump(mode="json")
    if process_editor_context is not None:
        metadata[PROCESS_EDITOR_CONTEXT_KEY] = process_editor_context.model_dump(mode="json")
    if project_task_id is not None:
        metadata["project_task_id"] = project_task_id
    if (editor_tool_surface == "project" and project_task_id is not None
            or editor_tool_surface == "document" and displayed_document_id is not None
            or editor_tool_surface == "process" and process_editor_context is not None):
        metadata[EDITOR_TOOL_SURFACE_KEY] = editor_tool_surface
    if direct_work_requested:
        metadata[WORK_REQUESTED_METADATA_KEY] = True
    if reasoning_effort_override is not None:
        metadata[WORK_REASONING_EFFORT_METADATA_KEY] = reasoning_effort_override
    connection_id, sender_external_id = connection.id, human.external_id
    if release_request_transaction:
        # The HTTP caller owns this preparation transaction. The journal and each
        # receiver need independent commits and must be able to acquire a connection.
        await get_db().commit()
    if not metadata:
        await dispatch_incoming(observation)
    else:
        await dispatch_incoming(observation, metadata=metadata)
    stored = await journal.stored_message(
        connection_id=connection_id,
        remote_message_id=str(client_message_id),
        direction="inbound",
    )
    if stored is None:
        raise RuntimeError("The native message was not persisted.")
    return await _message_dto(
        stored,
        human_external_id=sender_external_id,
        viewer_galaris_user_id=user_id,
    )


async def reconcile_internal_admissions(*, limit: int = 500) -> int:
    """Retry native inbound messages interrupted before durable round admission."""

    safe_limit = max(1, min(limit, 500))
    async with get_db_session():
        pending = list(
            (
                await get_db().execute(
                    select(Message.connection_id, Message.remote_message_id)
                    .where(
                        Message.platform == INTERNAL_PLATFORM,
                        Message.direction == "inbound",
                        Message.status.in_(("received", "failed")),
                    )
                    .order_by(Message.created_at, Message.id)
                    .limit(safe_limit)
                )
            ).all()
        )

    recovered = 0
    from .service import admit_incoming

    for connection_id, remote_message_id in pending:
        message = await journal.stored_message(
            connection_id=int(connection_id),
            remote_message_id=str(remote_message_id),
            direction="inbound",
        )
        if message is None:
            continue
        try:
            await admit_incoming(message)
        except Exception as exc:
            await journal.update_inbound_admission_status(
                connection_id=int(connection_id),
                remote_message_id=str(remote_message_id),
                status="failed",
                error=type(exc).__name__,
            )
            logger.exception(
                "Chat admission recovery failed: connection={} message={}",
                connection_id,
                message.id,
            )
            continue
        await journal.update_inbound_admission_status(
            connection_id=int(connection_id),
            remote_message_id=str(remote_message_id),
            status="admitted",
        )
        recovered += 1
    if recovered:
        logger.info("Chat admissions recovered: count={}", recovered)
    return recovered


async def internal_outbound_observation(
    connection_id: int,
    room_external_id: str,
    text: str,
    *,
    reply_to: str | None = None,
    attachments: list[ObservedMessengerFile] | None = None,
) -> ObservedMessengerMessage:
    scope = await internal_connection(connection_id)
    if scope is None or not scope.active:
        raise PermissionError("The Chat connection is inactive.")
    room = await get_db().scalar(
        select(Room).where(
            Room.connection_id == connection_id,
            Room.external_id == room_external_id,
        )
    )
    if room is None:
        raise LookupError("The Chat room is unknown.")
    if not await _room_has_expected_agent(room.id, scope.agent_id):
        raise PermissionError("The Chat room must contain its unique agent.")
    agent = await get_db().scalar(
        select(MessengerUser).where(
            MessengerUser.service_id == scope.service_id,
            MessengerUser.agent_id == scope.agent_id,
        )
    )
    if agent is None:
        raise LookupError("The Chat agent identity is missing.")
    recipient = await get_db().scalar(
        select(MessengerUser)
        .join(RoomUser, RoomUser.user_id == MessengerUser.id)
        .where(
            RoomUser.room_id == room.id,
            MessengerUser.is_ai.is_(False),
        )
        .order_by(RoomUser.joined_at)
        .limit(1)
    )
    return ObservedMessengerMessage(
        id=str(uuid4()),
        platform=INTERNAL_PLATFORM,
        service_id=scope.service_id,
        sender=ObservedMessengerUser(
            id=agent.external_id,
            display_name=agent.display_name,
            agent_id=agent.agent_id,
            is_ai=True,
            connection_id=connection_id,
            service_id=scope.service_id,
        ),
        recipient=(
            ObservedMessengerUser(
                id=recipient.external_id,
                display_name=recipient.display_name,
                connection_id=connection_id,
                service_id=scope.service_id,
            )
            if recipient is not None
            else None
        ),
        room=ObservedMessengerRoom(
            id=room.external_id,
            local_id=room.id,
            label=room.label,
            kind=cast(Literal["direct", "group"], room.kind),
            conversation_type=cast(Literal["audio", "text"], room.conversation_type),
            connection_id=connection_id,
            service_id=scope.service_id,
        ),
        text=text,
        attachments=list(attachments or []),
        reply_to=reply_to,
        # Internal messages have no remote provider clock; the journal owns their precise time.
        time=0,
    )


async def internal_history_observations(
    connection_id: int, room_external_id: str, limit: int
) -> list[ObservedMessengerMessage]:
    rows = await journal.history(connection_id, room_external_id, min(limit, 500))
    observations: list[ObservedMessengerMessage] = []
    for row in rows:
        observations.append(
            ObservedMessengerMessage(
                id=row.remote_message_id,
                local_id=row.id,
                platform=row.platform,
                service_id=row.service_id,
                sender=(
                    ObservedMessengerUser(
                        id=row.sender.external_id,
                        display_name=row.sender.display_name,
                        agent_id=row.sender.agent_id,
                        is_ai=row.sender.is_ai,
                    )
                    if row.sender is not None
                    else None
                ),
                recipient=(
                    ObservedMessengerUser(
                        id=row.recipient.external_id,
                        display_name=row.recipient.display_name,
                        agent_id=row.recipient.agent_id,
                        is_ai=row.recipient.is_ai,
                    )
                    if row.recipient is not None
                    else None
                ),
                room=ObservedMessengerRoom(
                    id=row.room.external_id if row.room is not None else room_external_id,
                    local_id=row.messenger_room_id,
                    label=row.room.label if row.room is not None else "",
                    kind=cast(
                        Literal["direct", "group"],
                        row.room.kind if row.room is not None else "group",
                    ),
                    conversation_type=cast(
                        Literal["audio", "text"],
                        row.room.conversation_type if row.room is not None else "text",
                    ),
                ),
                text=row.text,
                attachments=[
                    ObservedMessengerFile(
                        id=file.external_identifier or str(file.id),
                        local_id=file.id,
                        name=file.name,
                        mime=file.mime_type,
                        size=file.size_bytes,
                        kind=cast(
                            Literal["image", "audio", "video", "document", "other"],
                            file.kind,
                        ),
                    )
                    for file in row.files
                ],
                reply_to=row.reply_to,
                time=int(row.created_at.timestamp()),
            )
        )
    return observations


async def internal_file_access(
    *, user_id: int, room_id: UUID, file_id: UUID
) -> NativeMessengerFileAccess | None:
    if await room_membership(user_id, room_id) is None:
        return None
    row = (
        await get_db().execute(
            select(File, Message)
            .join(Attachment, Attachment.file_id == File.id)
            .join(Message, Message.id == Attachment.message_id)
            .where(
                File.id == file_id,
                Message.messenger_room_id == room_id,
            )
        )
    ).one_or_none()
    if row is None:
        return None
    file, message = row
    await journal.hydrate_file_names([file])
    return NativeMessengerFileAccess(
        id=file.id,
        room_id=room_id,
        connection_id=message.connection_id,
        name=file.name,
        mime_type=file.mime_type,
        size_bytes=file.size_bytes,
        kind=file.kind,
    )


async def internal_file_for_connection(
    *, connection_id: int, room_external_id: str, file_id: UUID
) -> NativeMessengerFileAccess | None:
    row = (
        await get_db().execute(
            select(File, Message, Room)
            .join(Attachment, Attachment.file_id == File.id)
            .join(Message, Message.id == Attachment.message_id)
            .join(Room, Room.id == Message.messenger_room_id)
            .where(
                File.id == file_id,
                File.connection_id == connection_id,
                Room.connection_id == connection_id,
                Room.external_id == room_external_id,
            )
        )
    ).one_or_none()
    if row is None:
        return None
    file, _message, room = row
    await journal.hydrate_file_names([file])
    return NativeMessengerFileAccess(
        id=file.id,
        room_id=room.id,
        connection_id=connection_id,
        name=file.name,
        mime_type=file.mime_type,
        size_bytes=file.size_bytes,
        kind=file.kind,
    )


__all__ = [
    "CHAT_TOOL_CODE",
    "agent_external_id",
    "create_internal_room",
    "get_internal_room",
    "has_room_access",
    "human_external_id",
    "internal_agent_avatar",
    "internal_connection",
    "internal_direct_room_observation",
    "internal_file_access",
    "internal_file_for_connection",
    "internal_history_observations",
    "internal_outbound_observation",
    "search_internal_users",
    "list_internal_agents",
    "list_internal_agent_page",
    "internal_agent_profile",
    "list_internal_messages",
    "list_internal_rooms",
    "mark_chat_room_read",
    "relay_chat_read_marker",
    "mark_internal_room_read",
    "set_internal_room_muted",
    "set_chat_room_archived",
    "set_chat_room_muted",
    "count_chat_unread",
    "update_chat_room_preferences",
    "touch_chat_room",
    "live_internal_file_ids",
    "publish_internal_message",
    "reassign_chat_message_topic",
    "reconcile_internal_admissions",
    "room_membership",
]
