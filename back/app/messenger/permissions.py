"""Remembered permissions built on the canonical human-choice mechanism."""
from __future__ import annotations

from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

from loguru import logger
from sqlalchemy import func, or_, select, update
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db
from core.i18n import current_language, t
from core.user import UserModel

from .interactions import ChoiceOption, ChoiceRequest, ChoiceResolution, PendingChoice, create_choice, register_choice_handler
from .models import Interaction, PermissionDecision, MessengerUser, Room
from .facade import MessengerFacade
from .permission_schemas import PermissionPage, PermissionRead
from .events import interaction_changed

KIND = "remembered_permission"


async def list_decisions(*, managed_agent_ids: frozenset[int] | None,
                         agent_id: int | None, allowed: bool | None,
                         offset: int, limit: int, pending: bool | None = None,
                         user_id: int | None = None, search: str = "") -> PermissionPage:
    query = select(PermissionDecision)
    if managed_agent_ids is not None:
        query = query.where(PermissionDecision.agent_id.in_(managed_agent_ids))
    if agent_id is not None:
        query = query.where(PermissionDecision.agent_id == agent_id)
    if search.strip():
        needle = search.strip().lower()
        query = query.where(or_(func.lower(PermissionDecision.question).contains(needle, autoescape=True),
            func.lower(PermissionDecision.permission_key).contains(needle, autoescape=True)))
    base = query.subquery()
    counts = (await get_db().execute(select(
        func.count().filter(base.c.allowed.is_(True)), func.count().filter(base.c.allowed.is_(False)),
        func.count().filter(base.c.allowed.is_(None)),
    ).select_from(base))).one()
    if pending:
        query = query.where(PermissionDecision.allowed.is_(None))
    elif pending is False:
        query = query.where(PermissionDecision.allowed.is_not(None))
    if allowed is not None:
        query = query.where(PermissionDecision.allowed.is_(allowed))
    db = get_db()
    total = await db.scalar(select(func.count()).select_from(query.subquery())) or 0
    rows = await db.execute(query.add_columns(func.coalesce(UserModel.display_name, UserModel.email))
                            .outerjoin(UserModel, UserModel.id == PermissionDecision.approver_user_id)
                            .order_by(PermissionDecision.created_at.desc(), PermissionDecision.id)
                            .offset(offset).limit(limit))
    items: list[PermissionRead] = []
    records = list(rows)
    interactions = {row.id: row for row in await db.scalars(select(Interaction).where(
        Interaction.id.in_([record.interaction_id for record, _ in records if record.allowed is None
                           and record.interaction_id is not None]),
    ))}
    policies: dict[int, int | None] = {}
    for record, label in records:
        item = PermissionRead.model_validate(record)
        item.approver_label = label or str(record.approver_user_id)
        from app.agent import authorization_policy
        if record.agent_id not in policies:
            try:
                policies[record.agent_id] = (await authorization_policy(record.agent_id)).manager_user_id
            except PermissionError:
                policies[record.agent_id] = None
        manager = policies[record.agent_id]
        item.active = manager == record.approver_user_id
        item.can_decide = item.active and user_id == manager and record.allowed is not None
        interaction = interactions.get(record.interaction_id) if record.interaction_id else None
        if interaction is not None:
            item.question = interaction.body
            from app.agent import authorization_policy
            try:
                policy = await authorization_policy(record.agent_id)
                item.can_answer = (user_id == record.approver_user_id == policy.manager_user_id
                    and interaction.status == "PENDING" and not interaction.has_expired(datetime.now(timezone.utc)))
            except PermissionError:
                pass
            if item.can_answer:
                item.options = [{"id": str(option["id"]), "label": str(option["label"])}
                                for option in interaction.options]
        items.append(item)
    return PermissionPage(items=items, total=total, counts={"allowed": counts[0], "denied": counts[1], "pending": counts[2]})


async def change_decision(identifier: UUID, *, user_id: int, allowed: bool) -> bool:
    """Replace a settled decision without changing the historical Chat resolution."""
    from app.agent import authorization_policy
    db = get_db()
    identity = await db.scalar(select(PermissionDecision.agent_id).where(PermissionDecision.id == identifier))
    if identity is None:
        return False
    policy = await authorization_policy(identity, lock=True)
    record = await db.scalar(select(PermissionDecision).where(PermissionDecision.id == identifier)
        .with_for_update().execution_options(populate_existing=True))
    if (record is None or record.allowed is None or record.approver_user_id != user_id
            or policy.manager_user_id != user_id):
        return False
    if record.allowed == allowed:
        return True
    record.soft_delete()
    await db.flush()
    db.add(PermissionDecision(agent_id=record.agent_id, permission_key=record.permission_key,
        question=record.question, approver_user_id=user_id, allowed=allowed, answered_at=datetime.now(timezone.utc)))
    await db.commit()
    return True


async def answer_permission(identifier: UUID, *, user_id: int, option_id: str) -> bool:
    """Resolve the persisted human choice through its canonical delivery mechanism."""
    from app.agent import authorization_policy
    from .interactions import resolve_pending_choice
    db = get_db()
    record = await db.get(PermissionDecision, identifier)
    if record is None or record.approver_user_id != user_id or record.allowed is not None:
        return False
    policy = await authorization_policy(record.agent_id)
    if policy.manager_user_id != user_id or record.interaction_id is None:
        return False
    interaction = await db.get(Interaction, record.interaction_id)
    if interaction is None or interaction.room_id is None:
        return False
    _, delivered = await resolve_pending_choice(reference=interaction.reference, option_id=option_id,
        response_text="", agent_id=record.agent_id, connection_id=interaction.connection_id,
        service_id=interaction.service_id, room_id=interaction.room_id, user_id=interaction.user_id)
    await db.refresh(record)
    return delivered and record.allowed is not None


async def delete_decision(identifier: UUID, *, managed_agent_ids: frozenset[int] | None) -> bool:
    db = get_db()
    record = await db.scalar(select(PermissionDecision).where(
        PermissionDecision.id == identifier,
    ).with_for_update())
    if record is None or (managed_agent_ids is not None and record.agent_id not in managed_agent_ids):
        return False
    record.soft_delete()
    expired = await _expire_question(record)
    await db.commit()
    if expired is not None:
        await interaction_changed.send_async(expired)
    return True


async def _expire_question(record: PermissionDecision) -> Interaction | None:
    if record.interaction_id is None:
        return None
    interaction = await get_db().get(Interaction, record.interaction_id)
    if interaction is not None and interaction.status == "PENDING":
        interaction.expires_at = datetime.now(timezone.utc)
        await get_db().flush()
        return interaction
    return None


async def request_permission(agent_id: int, key: str, question: str, *,
                             always_key: str | None = None, always_question: str | None = None) -> PermissionDecision:
    """Return a current decision, creating at most one active question per key."""
    from app.agent import get_agent_record
    if not key or len(key) > 512 or not question or len(question) > 4000:
        raise ValueError("Invalid permission request")
    if always_key is not None and (not always_key or len(always_key) > 512 or always_key == key
                                   or not always_question or len(always_question) > 4000):
        raise ValueError("Invalid reusable permission scope")
    agent = await get_agent_record(agent_id)
    if agent is None:
        raise PermissionError("The agent has no permission approver")
    db = get_db()
    expired: Interaction | None = None
    record = await db.scalar(select(PermissionDecision).where(
        PermissionDecision.agent_id == agent_id, PermissionDecision.permission_key == key,
    ).execution_options(populate_existing=True))
    # An old manager's decision cannot silently become a new manager's decision.
    if record is not None and record.approver_user_id != agent.user_id:
        record.soft_delete()
        expired = await _expire_question(record)
        await db.flush()
        record = None
    if record is None:
        await db.execute(insert(PermissionDecision).values(
            id=uuid4(), agent_id=agent_id, permission_key=key, question=question,
            approver_user_id=agent.user_id,
        ).on_conflict_do_nothing(index_elements=["agent_id", "permission_key"],
                                index_where=PermissionDecision.deleted_at.is_(None)))
        await db.commit()
        if expired is not None:
            await interaction_changed.send_async(expired)
        record = await db.scalar(select(PermissionDecision).where(
            PermissionDecision.agent_id == agent_id, PermissionDecision.permission_key == key,
        ).execution_options(populate_existing=True))
    if record is None:
        raise RuntimeError("Permission request was concurrently removed; retry")
    if record.allowed is None:
        await _notify(record, always_key=always_key, always_question=always_question)
    return record


async def get_permission_decision(agent_id: int, key: str) -> PermissionDecision | None:
    """Inspect a current human decision without creating or answering a question."""
    from app.agent import authorization_policy
    policy = await authorization_policy(agent_id)
    return await get_db().scalar(select(PermissionDecision).where(
        PermissionDecision.agent_id == agent_id, PermissionDecision.permission_key == key,
        PermissionDecision.approver_user_id == policy.manager_user_id,
    ).execution_options(populate_existing=True))


async def notification_target(record: PermissionDecision) -> tuple[MessengerFacade, Room, str]:
    from .service import messenger_for_agent, messenger_for_agent_kind

    db = get_db()
    messenger = await messenger_for_agent(record.agent_id)
    if messenger is None:
        messenger = await messenger_for_agent_kind(record.agent_id, "internal")
    identity = await db.scalar(select(MessengerUser).where(
        MessengerUser.service_id == messenger.service_id,
        MessengerUser.galaris_user_id == record.approver_user_id,
        MessengerUser.is_ai.is_(False),
    ).limit(1))
    if identity is None and messenger.kind != "internal":
        messenger = await messenger_for_agent_kind(record.agent_id, "internal")
    external_user = identity.external_id if identity is not None else f"user:{record.approver_user_id}"
    try:
        room = await messenger.ensure_direct_room(external_user)
    except (LookupError, PermissionError) as exc:
        # A first internal conversation also creates the verified identity.
        # Existing contact-policy denials must still propagate unchanged.
        if messenger.kind != "internal" or (isinstance(exc, PermissionError) and identity is not None):
            raise
        from .native_facade import create_internal_room
        created = await create_internal_room(actor_user_id=record.approver_user_id, agent_id=record.agent_id)
        if created is None:
            raise LookupError("No internal channel for the permission approver") from None
        room = await messenger.ensure_direct_room(external_user)
    return messenger, room, external_user


async def _notify(record: PermissionDecision, *, always_key: str | None = None,
                  always_question: str | None = None) -> None:
    """A durable lease prevents concurrent sends; failed delivery can be retried."""

    now = datetime.now(timezone.utc)
    db = get_db()
    previous = await db.scalar(select(Interaction).where(
        Interaction.kind == KIND,
        Interaction.metadata_["permission_decision_id"].as_string() == str(record.id),
    ).order_by(Interaction.created_at.desc()).limit(1))
    scope_changed = previous is not None and (previous.metadata_.get("always_key") != always_key
        or (always_key is not None and not any(option.get("id") == "deny_always" for option in previous.options)))
    if previous is not None and not previous.has_expired(now) and not scope_changed:
        if record.interaction_id != previous.id:
            record.interaction_id = previous.id
            await db.commit()
        return
    if previous is not None and scope_changed and previous.status == "PENDING":
        previous.expires_at = now
    if record.interaction_id is not None:
        # A timed-out question must not make an undecided permission unusable.
        record.interaction_id = None
        record.notification_after = None
        await db.flush()
    claimed = await db.scalar(update(PermissionDecision).where(
        PermissionDecision.id == record.id, PermissionDecision.allowed.is_(None),
        PermissionDecision.interaction_id.is_(None),
        or_(PermissionDecision.notification_after.is_(None), PermissionDecision.notification_after <= now),
    ).values(notification_after=now + timedelta(seconds=60)).returning(PermissionDecision.id))
    await db.commit()
    if previous is not None and scope_changed:
        await interaction_changed.send_async(previous)
    if claimed is None:
        return
    try:
        messenger, room, external_user = await notification_target(record)
        language = await current_language(user_id=record.approver_user_id)
        options = [
            ChoiceOption(id="allow", label=t("permissions.allow", language), aliases=["yes", "oui", "ok", "是"]),
            ChoiceOption(id="deny", label=t("permissions.deny", language), aliases=["no", "non", "否"]),
        ]
        metadata: dict[str, object] = {"permission_decision_id": str(record.id)}
        if always_key is not None:
            options.append(ChoiceOption(id="allow_always", label=t("permissions.allow_all_sites", language)))
            options.append(ChoiceOption(id="deny_always", label=t("permissions.deny_all_sites", language)))
            metadata.update(always_key=always_key, always_question=always_question)
        interaction = await create_choice(
            messenger, agent_id=record.agent_id, room_id=str(room.id), user_id=external_user,
            request=ChoiceRequest(
                kind=KIND, title=t("permissions.title", language),
                body=record.question + ("\n\n" + always_question if always_question else ""),
                options=options, metadata=metadata,
                timeout_seconds=604800, language=language,
            ),
            idempotency_key=f"permission:{record.id}:{previous.id if previous is not None else 'initial'}",
        )
        record.interaction_id = interaction.id
        await db.commit()
    except Exception:
        logger.exception("Permission notification failed for {}", record.id)


async def _answer(interaction: PendingChoice, resolution: ChoiceResolution) -> None:
    from app.agent import authorization_policy
    agent_id = interaction.agent_id
    if agent_id is None or resolution.option_id not in {"allow", "deny", "allow_always", "deny_always"}:
        return
    policy = await authorization_policy(agent_id, lock=True)
    identifier = UUID(str(interaction.metadata["permission_decision_id"]))
    db = get_db()
    record = await db.scalar(select(PermissionDecision).where(
        PermissionDecision.id == identifier,
    ).with_for_update().execution_options(populate_existing=True))
    if (record is None or record.allowed is not None or record.agent_id != interaction.agent_id
            or record.interaction_id != interaction.id):
        return
    if policy.manager_user_id != record.approver_user_id:
        return
    from core.authorize import check_assigned_privilege
    if not await check_assigned_privilege(record.approver_user_id, "PERMISSION_DECIDE", db):
        return
    now = datetime.now(timezone.utc)
    allowed = resolution.option_id in {"allow", "allow_always"}
    if resolution.option_id in {"allow_always", "deny_always"}:
        key = str(interaction.metadata.get("always_key") or "")
        question = str(interaction.metadata.get("always_question") or "")
        if not key or len(key) > 512 or not question or len(question) > 4000:
            return
        # The server-issued question owns this scope; answers cannot supply a key.
        await db.execute(insert(PermissionDecision).values(
            id=uuid4(), agent_id=record.agent_id, permission_key=key, question=question,
            approver_user_id=record.approver_user_id, allowed=allowed, answered_at=now,
        ).on_conflict_do_update(index_elements=["agent_id", "permission_key"],
                               index_where=PermissionDecision.deleted_at.is_(None),
                               set_={"allowed": allowed, "answered_at": now, "question": question,
                                     "approver_user_id": record.approver_user_id}))
        # Revoking the broad grant must ask again, including this original method.
        record.soft_delete()
    record.allowed = allowed
    record.answered_at = now
    record.interaction_id = interaction.id
    await db.commit()


register_choice_handler(KIND, _answer, required_privileges=("PERMISSION_DECIDE",))
