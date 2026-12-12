"""Deliver Rust permission choices through the active Messenger providers."""

import asyncio
from datetime import datetime, timedelta, timezone
from uuid import uuid4

from loguru import logger
from sqlalchemy import or_, select

from core.database import get_db, get_db_session

from .events import interaction_changed
from .interactions import ChoiceOption, ChoiceRequest, render_choice_text
from .models import Interaction, MessengerUser, PermissionDecision
from .permissions import KIND, notification_target


async def deliver_queued_permission() -> bool:
    """Claim one durable choice. A crashed resolver can be replaced after 60s."""
    from app.agent import authorization_policy
    from app.connection import Connection
    from app.services import ServiceModel

    db = get_db()
    now = datetime.now(timezone.utc)
    row = (await db.execute(
        select(Interaction, PermissionDecision)
        .join(PermissionDecision, PermissionDecision.interaction_id == Interaction.id)
        .where(
            Interaction.kind == KIND,
            Interaction.status == "QUEUED",
            Interaction.unexpired_at(now),
            or_(Interaction.processing_expires_at.is_(None), Interaction.processing_expires_at <= now),
            PermissionDecision.allowed.is_(None),
            PermissionDecision.deleted_at.is_(None),
            PermissionDecision.agent_id == Interaction.agent_id,
            PermissionDecision.permission_key.startswith("browser:v1:"),
        )
        .order_by(Interaction.created_at, Interaction.id)
        .limit(1)
        .with_for_update(of=Interaction, skip_locked=True)
    )).one_or_none()
    if row is None:
        return False

    choice, record = row
    token = uuid4()
    choice.processing_token = token
    choice.processing_expires_at = now + timedelta(seconds=60)
    await db.commit()

    async def current() -> bool:
        policy = await authorization_policy(record.agent_id, lock=True)
        return (
            policy.manager_user_id == record.approver_user_id
            and choice.metadata_.get("permission_decision_id") == str(record.id)
            and await db.scalar(
                select(Connection.id).join(ServiceModel, Connection.service_id == ServiceModel.id)
                .where(Connection.agent_id == record.agent_id, Connection.active.is_(True),
                       ServiceModel.code == "browser").limit(1)
            ) is not None
        )

    if not await current():
        return True
    await db.commit()
    messenger, room, recipient = await notification_target(record)
    request = ChoiceRequest(
        kind=KIND, title=choice.title, body=choice.body,
        options=[ChoiceOption.model_validate(option) for option in choice.options],
        language=str(choice.metadata_.get("language", "")),
    )
    text = render_choice_text(request, choice.reference)

    # Recheck the actor and original decision after remote room discovery.
    # Preserve the same lock order as interactive revocation and resolution.
    if not await current():
        return True
    active = await db.scalar(select(PermissionDecision.id).where(
        PermissionDecision.id == record.id,
        PermissionDecision.allowed.is_(None),
        PermissionDecision.deleted_at.is_(None),
        PermissionDecision.interaction_id == choice.id,
        PermissionDecision.approver_user_id == record.approver_user_id,
    ).with_for_update())
    if active is None:
        return True
    leased = await db.scalar(select(Interaction.id).where(
        Interaction.id == choice.id, Interaction.processing_token == token,
        Interaction.status == "QUEUED", Interaction.unexpired_at(datetime.now(timezone.utc)),
    ).with_for_update())
    if leased is None:
        return True
    identity = await db.scalar(select(MessengerUser.id).join(
        Connection, Connection.service_id == MessengerUser.service_id,
    ).where(
        Connection.id == messenger.connection_id, Connection.active.is_(True),
        Connection.agent_id == record.agent_id, Connection.service_id == messenger.service_id,
        MessengerUser.external_id == recipient, MessengerUser.is_ai.is_(False),
        MessengerUser.galaris_user_id == record.approver_user_id,
    ).with_for_update(read=True))
    if identity is None:
        return True

    # A transport may have accepted the send before losing its receipt. Never
    # issue a second send after handoff. The bound choice remains answerable
    # from Permissions even if no provider receipt can be recovered.
    choice.service_id = messenger.service_id
    choice.connection_id = messenger.connection_id
    choice.room_id = str(room.id)
    choice.user_id = recipient
    choice.status = "PENDING"
    choice.processing_token = None
    choice.processing_expires_at = None
    await db.commit()
    sent = await messenger.send_to_room(
        str(room.id), text, journal_metadata={"permission_choice": str(choice.id)},
    )
    choice.prompt_message_id = str(sent.id)
    await db.commit()
    await interaction_changed.send_async(choice)
    return True


async def supervise_permission_delivery() -> None:
    while True:
        try:
            async with get_db_session():
                delivered = await deliver_queued_permission()
            if delivered:
                continue
        except Exception:
            logger.exception("Could not deliver a queued Messenger permission")
        await asyncio.sleep(2)
