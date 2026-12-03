"""Original Dream Topic reconciliation as the native upgrade parity oracle."""

from collections import defaultdict
from typing import Any, cast
from uuid import UUID

from sqlalchemy import String, cast as sql_cast, func, select, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.connection import Connection
from app.dream.models import DreamReceipt
from app.dream.service import replayable_topic_application
from app.messenger import Interaction, Message, MessengerUser
from app.task import Task
from app.topic import Topic, TopicClassification


def _checkpoint_topic_id(payload: object) -> UUID | None:
    if not isinstance(payload, dict):
        return None
    checkpoint = cast(dict[str, Any], payload)
    try:
        decision = TopicClassification.model_validate(checkpoint.get("decision"))
    except ValueError:
        return None
    creation_mode = str(checkpoint.get("creation_mode") or "propose")
    if decision.action == "create" and creation_mode != "auto":
        return None
    return decision.topic_id


async def reconcile_legacy(session: AsyncSession) -> None:
    rows = (
        await session.execute(
            select(
                DreamReceipt.subject_kind,
                DreamReceipt.subject_id,
                DreamReceipt.prepared_payload,
            ).where(
                DreamReceipt.mechanism_key.in_(
                    ("topic.classify_message", "topic.classify_task")
                ),
                replayable_topic_application(),
            )
        )
    ).all()
    message_ids: dict[UUID, list[UUID]] = defaultdict(list)
    task_ids: dict[UUID, list[UUID]] = defaultdict(list)
    for subject_kind, raw_subject_id, payload in rows:
        topic_id = _checkpoint_topic_id(payload)
        if topic_id is None:
            continue
        try:
            subject_id = UUID(str(raw_subject_id))
        except ValueError:
            continue
        if subject_kind == "message":
            message_ids[topic_id].append(subject_id)
        elif subject_kind == "task":
            task_ids[topic_id].append(subject_id)

    candidate_topic_ids = set(message_ids) | set(task_ids)
    if not candidate_topic_ids:
        return
    active_topic_ids = set(
        (
            await session.scalars(
                select(Topic.id).where(
                    Topic.id.in_(candidate_topic_ids),
                    Topic.deleted_at.is_(None),
                )
            )
        ).all()
    )
    for topic_id in sorted(active_topic_ids, key=str):
        target_message_ids = message_ids.get(topic_id, [])
        if target_message_ids:
            await session.scalars(
                update(Message)
                .where(
                    Message.id.in_(target_message_ids),
                    Message.topic_id.is_(None),
                    Message.deleted_at.is_(None),
                )
                .values(topic_id=topic_id)
                .returning(Message.id)
            )
        target_task_ids = task_ids.get(topic_id, [])
        if target_task_ids:
            await session.scalars(
                update(Task)
                .where(
                    Task.id.in_(target_task_ids),
                    Task.topic_id.is_(None),
                    Task.deleted_at.is_(None),
                )
                .values(topic_id=topic_id)
                .returning(Task.id)
            )


async def reconcile_approval_legacy(session: AsyncSession) -> None:
    await session.scalars(
        update(Interaction)
        .where(
            Interaction.kind == "topic_creation_approval",
            Interaction.status == "PENDING",
            Interaction.expires_at > func.now(),
            Interaction.metadata_["subject_kind"].as_string() == "message",
            Interaction.metadata_["subject_id"].as_string() == sql_cast(Message.id, String),
            Message.direction == "inbound",
            Message.deleted_at.is_(None),
            Interaction.connection_id == Message.connection_id,
            Connection.id == Message.connection_id,
            Connection.agent_id == Interaction.agent_id,
            Interaction.service_id == Message.service_id,
            Interaction.room_id == sql_cast(Message.messenger_room_id, String),
            MessengerUser.id == Message.messenger_user_id,
            MessengerUser.service_id == Message.service_id,
            MessengerUser.external_id == Message.user_id,
            MessengerUser.deleted_at.is_(None),
            Interaction.user_id == sql_cast(MessengerUser.id, String),
            Interaction.user_id != MessengerUser.external_id,
        )
        .values(user_id=MessengerUser.external_id)
        .returning(Interaction.id)
        .execution_options(synchronize_session=False)
    )


async def retire_skill_learning_legacy(session: AsyncSession) -> None:
    await session.execute(update(DreamReceipt).where(
        DreamReceipt.mechanism_key == "skill.learn_task_outcome",
        DreamReceipt.status.in_(("running", "retry")),
    ).values(
        status="error", lease_token=None, lease_owner=None, lease_expires_at=None,
        last_error="Replaced by the weekly retrospective.",
    ))
