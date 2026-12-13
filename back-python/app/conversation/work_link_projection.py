"""Conversation-scoped projection of durable Work trees."""

from __future__ import annotations

from collections.abc import Sequence
from uuid import UUID

from sqlalchemy import and_, cast, func, or_, select
from sqlalchemy.dialects.postgresql import JSONPATH

from app.connection import Connection
from app.messenger import Message, Room
from app.work import Work, WorkRead, WorkStatus
from core.database import get_db

from .contracts import ConversationWork, ConversationWorkTree
from .models import (
    ConversationRound,
    ConversationRoundMessage,
    ConversationWorkLink,
)


async def visible_room_message_ids(
    room_id: UUID,
    from_message_id: UUID | None,
) -> tuple[UUID, ...]:
    """Return the contiguous message window currently projected by Chat."""

    query = Message.histo_filter(
        select(Message.id).where(Message.messenger_room_id == room_id)
    )
    if from_message_id is not None:
        anchor = await get_db().scalar(
            Message.histo_filter(
                select(Message).where(
                    Message.id == from_message_id,
                    Message.messenger_room_id == room_id,
                )
            )
        )
        if anchor is None:
            return ()
        query = query.where(
            or_(
                Message.created_at > anchor.created_at,
                and_(
                    Message.created_at == anchor.created_at,
                    Message.id >= anchor.id,
                ),
            )
        )
    rows = await get_db().scalars(query.order_by(Message.created_at, Message.id))
    return tuple(rows.all())


async def visible_room_round_ids(
    room_id: UUID,
    from_message_id: UUID | None,
) -> tuple[UUID, ...]:
    """Resolve rounds touching the visible, contiguous message window."""

    message_ids = await visible_room_message_ids(room_id, from_message_id)
    if not message_ids:
        return ()
    rows = await get_db().scalars(
        select(ConversationRoundMessage.round_id)
        .join(
            ConversationRound,
            ConversationRound.id == ConversationRoundMessage.round_id,
        )
        .where(
            ConversationRound.room_id == room_id,
            ConversationRoundMessage.message_id.in_(message_ids),
        )
        .distinct()
    )
    return tuple(rows.all())


async def list_room_work_ids_for_rounds(
    room_id: UUID,
    round_ids: Sequence[UUID],
) -> tuple[UUID, ...]:
    """Return every Work ID in the tree rooted in conversation rounds.

    ``parent_id`` is the canonical execution hierarchy. ``source_work_id`` is also
    traversed because it records causal delegation even when an explicit parent was
    supplied. A distinct recursive CTE makes arbitrary depth finite even if corrupt
    historical data contains a cycle.
    """

    normalized_round_ids = tuple(dict.fromkeys(round_ids))
    if not normalized_round_ids:
        return ()

    root_ids = (
        Work.histo_filter(
            select(Work.id)
            .join(ConversationWorkLink, ConversationWorkLink.work_id == Work.id)
            .join(ConversationRound, ConversationRound.id == ConversationWorkLink.round_id)
            .where(
                ConversationRound.room_id == room_id,
                ConversationRound.id.in_(normalized_round_ids),
            )
        )
        .cte("conversation_work_tree", recursive=True)
    )
    descendants = Work.histo_filter(
        select(Work.id).join(
            root_ids,
            or_(
                Work.parent_id == root_ids.c.id,
                Work.source_work_id == root_ids.c.id,
            ),
        )
    )
    work_tree = root_ids.union(descendants)
    return tuple((await get_db().scalars(select(work_tree.c.id))).all())


async def list_room_work_items_for_rounds(
    room_id: UUID,
    round_ids: Sequence[UUID],
    *,
    page: int = 1,
    page_size: int = 10,
) -> ConversationWorkTree:
    """Page linked work together with the room agent's ongoing and waiting WorkItems."""

    normalized_round_ids = tuple(dict.fromkeys(round_ids))
    tree_ids = await list_room_work_ids_for_rounds(room_id, normalized_round_ids)
    agent_id = select(Connection.agent_id).join(
        Room, Room.connection_id == Connection.id
    ).where(Room.id == room_id).scalar_subquery()
    ongoing_ids = await get_db().scalars(
        Work.histo_filter(
            select(Work.id).where(
                Work.agent_id == agent_id,
                Work.status.not_in((WorkStatus.SUCCESS, WorkStatus.ERROR, WorkStatus.PAUSE)),
                # Automatic waits retain their resume phase and may be paused.
                # A manual pause alone does not add unrelated work to Chat.
                or_(
                    Work.paused.is_(False),
                    ~or_(
                        func.coalesce(Work.data["pause_reasons"].contains(["user"]), False),
                        func.coalesce(func.jsonb_path_exists(
                            Work.data["pause_reasons"], cast('$[*] ? (@ like_regex "^agent:")', JSONPATH),
                        ), False),
                    ),
                ),
            )
        )
    )
    tree_ids = tuple(dict.fromkeys((*tree_ids, *ongoing_ids.all())))
    if not tree_ids:
        return ConversationWorkTree(total=0, page=page, page_size=page_size)
    rows = list(
        (
            await get_db().scalars(
                Work.histo_filter(
                    select(Work)
                    .where(Work.id.in_(tree_ids))
                    .order_by(Work.created_at.desc(), Work.id.desc())
                    .offset((page - 1) * page_size)
                    .limit(page_size)
                )
            )
        ).all()
    )
    direct_topic_rows = (
        await get_db().execute(
            select(ConversationWorkLink.work_id, ConversationRound.topic_id)
            .join(ConversationRound, ConversationRound.id == ConversationWorkLink.round_id)
            .where(
                ConversationRound.room_id == room_id,
                ConversationRound.id.in_(normalized_round_ids),
                ConversationWorkLink.work_id.in_(tuple(row.id for row in rows)),
            )
        )
    ).all()
    direct_topics = {
        work_id: topic_id for work_id, topic_id in direct_topic_rows
    }
    direct_ids = set(direct_topics)
    visible_ids = set(tree_ids)
    items: list[ConversationWork] = []
    for row in rows:
        tree_parent_id = (
            row.parent_id
            if row.parent_id in visible_ids and row.parent_id != row.id
            else row.source_work_id
            if row.source_work_id in visible_ids and row.source_work_id != row.id
            else None
        )
        work_data = WorkRead.model_validate(row).model_dump()
        if row.id in direct_topics:
            # In the Messenger projection, a directly admitted Work carries the exact
            # conversation-round Topic. This also corrects historical rows that were
            # classified independently while their round still had no Topic.
            work_data["topic_id"] = direct_topics[row.id]
        items.append(
            ConversationWork(
                **work_data,
                tree_parent_id=tree_parent_id,
                directly_linked=row.id in direct_ids,
            )
        )
    return ConversationWorkTree(
        items=items,
        total=len(tree_ids),
        page=page,
        page_size=page_size,
    )


async def list_room_work_items(
    room_id: UUID,
    from_message_id: UUID | None = None,
    *,
    page: int = 1,
    page_size: int = 10,
) -> ConversationWorkTree:
    """Return window-linked WorkItems plus ongoing work owned by the room's agent."""

    if from_message_id is None:
        round_ids = tuple(
            (
                await get_db().scalars(
                    select(ConversationRound.id).where(
                        ConversationRound.room_id == room_id
                    )
                )
            ).all()
        )
    else:
        round_ids = await visible_room_round_ids(room_id, from_message_id)
    return await list_room_work_items_for_rounds(
        room_id,
        round_ids,
        page=page,
        page_size=page_size,
    )
