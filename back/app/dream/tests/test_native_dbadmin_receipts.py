"""Verify exact historical Dream repairs with both PostgreSQL implementations."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection import Connection
from app.dream.dbadmin import register_dbadmin
from app.dream.models import DreamReceipt
from app.dream.tests.topic_dbadmin_reference import reconcile_approval_legacy, retire_skill_learning_legacy
from app.messenger.models import Interaction, Message, MessengerUser, Room
from app.services.models import Service
from core.dbadmin import DbAdminRegistry
from core.dbadmin.actions import run_reconcilers
from core.user import UserModel


_AUDIT_MARK = datetime(2020, 1, 1, tzinfo=timezone.utc)


def _registry() -> DbAdminRegistry:
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    return registry


async def _snapshot(db: AsyncSession, model, records):
    rows = (await db.execute(select(model.__table__).where(
        model.__table__.c.id.in_(records.values()),
    ))).mappings()
    by_id = {row["id"]: dict(row) for row in rows}
    return {name: by_id[id_] for name, id_ in records.items()}


@pytest.mark.asyncio
async def test_compiled_approval_repair_requires_the_exact_historical_source(dbadmin_db: AsyncSession) -> None:
    db = dbadmin_db
    owner = UserModel(email="dream-repair-owner@example.test", hashed_password="synthetic")
    title = Title(label="Dream recipient repair", gender="X")
    service = Service(code="native-dream-recipients", label="Synthetic topic proposals")
    other_service = Service(code="native-dream-other-service", label="Synthetic second service")
    db.add_all([owner, title, service, other_service])
    await db.flush()
    agent = Agent(
        user_id=owner.id, title_id=title.id, first_name="Synthetic", last_name="Repair",
        code="native-dream-approval-agent",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(agent_id=agent.id, service_id=service.id)
    other_connection = Connection(agent_id=agent.id, service_id=other_service.id)
    recipient = MessengerUser(service_id=service.id, external_id="provider:primary")
    other_recipient = MessengerUser(service_id=service.id, external_id="provider:second")
    deleted_recipient = MessengerUser(
        service_id=service.id, external_id="provider:retired", deleted_at=_AUDIT_MARK,
    )
    wrong_service_recipient = MessengerUser(
        service_id=other_service.id, external_id=recipient.external_id,
    )
    db.add_all([connection, other_connection, recipient, other_recipient, deleted_recipient, wrong_service_recipient])
    await db.flush()
    room = Room(
        connection_id=connection.id, external_id="provider:room", label="Synthetic approval room",
        kind="direct", conversation_type="text",
    )
    db.add(room)
    await db.flush()

    def message(name: str, user: MessengerUser = recipient, **overrides) -> Message:
        return Message(**{
            "id": uuid4(), "connection_id": connection.id, "service_id": service.id,
            "platform": "internal", "remote_message_id": name, "direction": "inbound",
            "messenger_room_id": room.id, "messenger_user_id": user.id, "user_id": user.external_id,
            **overrides,
        })

    primary = message("primary")
    secondary = message("secondary", other_recipient)
    outbound = message("outbound", direction="outbound")
    deleted_message = message("deleted-source", deleted_at=_AUDIT_MARK)
    deleted_user = message("deleted-recipient", deleted_recipient)
    wrong_provider = message("foreign-recipient", wrong_service_recipient)
    conflicting_user = message("conflicting-user", user_id="provider:someone-else")
    db.add_all([primary, secondary, outbound, deleted_message, deleted_user, wrong_provider, conflicting_user])
    await db.flush()

    def subject(source: Message, kind: str = "message") -> dict[str, str]:
        return {"subject_kind": kind, "subject_id": str(source.id), "evidence": "kept"}

    expires = datetime.now(timezone.utc) + timedelta(days=1)
    cases = {
        "exact": {},
        "second": {"metadata_": subject(secondary), "user_id": str(other_recipient.id)},
        "already": {"user_id": recipient.external_id},
        "different_choice": {"kind": "tool_action_authorization"},
        "task": {"metadata_": subject(primary, "task")},
        "bad_reference": {"metadata_": {"subject_kind": "message", "subject_id": "not-a-message-uuid"}},
        "processing": {"status": "PROCESSING", "processing_token": uuid4()},
        "resolved": {"status": "RESOLVED", "resolution": {"option_id": "keep"}, "resolved_at": _AUDIT_MARK},
        "expired": {"expires_at": _AUDIT_MARK},
        "no_expiry": {"expires_at": None},
        "other_connection": {"connection_id": other_connection.id},
        "other_agent": {"agent_id": agent.id + 1},
        "other_room": {"room_id": room.external_id},
        "other_service": {"service_id": other_service.id},
        "outbound": {"metadata_": subject(outbound)},
        "deleted_source": {"metadata_": subject(deleted_message)},
        "deleted_user": {"metadata_": subject(deleted_user), "user_id": str(deleted_recipient.id)},
        "foreign_recipient": {"metadata_": subject(wrong_provider), "user_id": str(wrong_service_recipient.id)},
        "conflicting_user": {"metadata_": subject(conflicting_user)},
        "different_recipient": {"user_id": str(uuid4())},
    }

    ids = {name: uuid4() for name in cases}
    db.add_all(
        Interaction(**{
            "id": ids[name], "reference": f"repair{index:04}", "kind": "topic_creation_approval",
            "status": "PENDING", "agent_id": agent.id, "connection_id": connection.id,
            "service_id": service.id, "room_id": str(room.id), "user_id": str(recipient.id),
            "metadata_": subject(primary), "expires_at": expires, "title": "Synthetic approval",
            "options": [{"id": "keep", "label": "Keep"}], "prompt_message_id": "historical-prompt",
            **overrides,
        })
        for index, (name, overrides) in enumerate(cases.items())
    )
    await db.commit()
    before = await _snapshot(db, Interaction, ids)
    await reconcile_approval_legacy(db)
    await db.commit()
    legacy = await _snapshot(db, Interaction, ids)
    expected = {**before, "exact": {**before["exact"], "user_id": recipient.external_id},
                "second": {**before["second"], "user_id": other_recipient.external_id}}
    assert legacy == expected

    for name in ("exact", "second"):
        await db.execute(update(Interaction).where(Interaction.id == ids[name])
                         .values(user_id=before[name]["user_id"]))
    await db.commit()
    registry = _registry()
    assert await run_reconcilers(registry) == ()
    assert await _snapshot(db, Interaction, ids) == legacy
    assert await run_reconcilers(registry) == ()
    assert await _snapshot(db, Interaction, ids) == legacy


@pytest.mark.asyncio
async def test_compiled_retirement_matches_legacy_and_never_partially_releases_leases(dbadmin_db: AsyncSession) -> None:
    db = dbadmin_db
    old_key = "skill.learn_task_outcome"
    ids = {name: uuid4() for name in ("running", "retry", "success", "error", "unrelated")}
    db.add_all(
        DreamReceipt(
            id=id_, mechanism_key="skill.other" if name == "unrelated" else old_key,
            subject_kind="task_skill_learning", subject_id=f"synthetic-{name}",
            status="running" if name == "unrelated" else name, attempts=4, result_count=1,
            cost=0.25, prepared_payload={"evidence": [name]}, available_at=_AUDIT_MARK,
            last_error="Historical diagnostic",
            lease_token=uuid4(), lease_owner=f"synthetic-{name}",
            lease_expires_at=_AUDIT_MARK + timedelta(days=1), updated_at=_AUDIT_MARK,
        )
        for name, id_ in ids.items()
    )
    await db.commit()
    before = await _snapshot(db, DreamReceipt, ids)
    await retire_skill_learning_legacy(db)
    await db.commit()
    legacy = await _snapshot(db, DreamReceipt, ids)

    def normalize_timestamps(result):
        return {name: {**row, "updated_at": row["updated_at"] == _AUDIT_MARK} for name, row in result.items()}

    def reset():
        return (
            update(DreamReceipt).where(DreamReceipt.id == ids[name]).values(**{
                key: before[name][key] for key in
                ("status", "last_error", "lease_token", "lease_owner", "lease_expires_at", "updated_at")
            })
            for name in ("running", "retry")
        )

    expected = normalize_timestamps(before)
    for name in ("running", "retry"):
        expected[name].update(
            status="error", last_error="Replaced by the weekly retrospective.",
            lease_token=None, lease_owner=None, lease_expires_at=None, updated_at=False,
        )
    assert normalize_timestamps(legacy) == expected
    for statement in reset():
        await db.execute(statement)
    await db.commit()

    registry = _registry()
    assert await run_reconcilers(registry) == ()
    restored = await _snapshot(db, DreamReceipt, ids)
    assert normalize_timestamps(restored) == normalize_timestamps(legacy)
    assert await run_reconcilers(registry) == ()
    assert await _snapshot(db, DreamReceipt, ids) == restored

    for statement in reset():
        await db.execute(statement)
    await db.execute(text(
        "ALTER TABLE public.dream_receipts ADD CONSTRAINT synthetic_retirement_failure "
        "CHECK (subject_id <> 'synthetic-retry' OR status <> 'error')"
    ))
    await db.commit()
    issues = await run_reconcilers(registry)
    assert len(issues) == 1 and issues[0].fatal
    assert "synthetic_retirement_failure" in issues[0].message
    assert await _snapshot(db, DreamReceipt, ids) == before
