from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy import func, select, text
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection.models import Connection, ConnectionParam
from app.conversation.models import (
    ConversationRound,
    ConversationRoundAttempt,
    ConversationRoundMessage,
    ConversationTaskLink,
)
from app.messenger.dbadmin import register_dbadmin
from app.messenger.legacy_admission import (
    backfill_messenger_admissions,
    legacy_messenger_admissions_are_closed,
)
from app.messenger.models import Message, MessengerUser, Room
from app.messenger.user_service import reconcile_nextcloud_agent_identities
from app.task.models import Task, TaskAttempt, TaskStatus
from app.services.models import Service
from core.dbadmin import (
    DbAdminAction, DbAdminActionStatus, DbAdminNativeAction, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet,
)
from core.dbadmin.actions import run_actions
from core.dbadmin.models import DbAdminActionRecord
from core.user import UserModel


_CUTOVER = "app.messenger.close_legacy_inbound_admissions"
_CHECKSUM = "v1-quarantine-replays-and-durable-task-key"


def test_legacy_admission_selected_only_when_compiled_key_is_absent(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(DbAdminRegistry, "native_action_keys", lambda _registry, _group: frozenset({"app.messenger.unrelated"}))
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    (action,) = registry.actions
    assert isinstance(action, DbAdminAction)
    assert (action.key, action.phase, action.checksum) == (_CUTOVER, DbAdminPhase.AFTER_EXPAND, _CHECKSUM)
    assert action.predicate(SchemaTransitionSet(added_columns=frozenset({"tasks.messenger_message_id"})))
    assert not action.predicate(SchemaTransitionSet(added_columns=frozenset({"tasks.feedback"})))


async def _admission_state(db: AsyncSession) -> dict[str, list[dict[str, object]]]:
    state = {}
    for model in (Message, Task, TaskAttempt, ConversationRound, ConversationRoundAttempt,
                  ConversationRoundMessage, ConversationTaskLink):
        table = model.__table__
        state[table.name] = [dict(row) for row in (await db.execute(
            select(table).order_by(*table.primary_key.columns)
        )).mappings()]
    return state


def _migration_clock(
    state: dict[str, list[dict[str, object]]], timestamp: datetime,
) -> dict[str, list[dict[str, object]]]:
    return {table: [{key: "<migration clock>" if value == timestamp else value
                     for key, value in row.items()} for row in rows] for table, rows in state.items()}


@pytest.mark.asyncio
async def test_compiled_legacy_admission_backfill_preserves_history_and_resumes(dbadmin_db: AsyncSession) -> None:
    db = dbadmin_db
    suffix = uuid4().hex[:10]
    title = Title(label=f"Admission {suffix}", gender="X")
    owner = UserModel(email="admission-cutover@example.test", hashed_password="synthetic")
    tool = Service(
        code=f"admission-{suffix}",
        label="Admission",
        description="",
        connection_schema={},
    )
    db.add_all([title, tool, owner])
    await db.flush()
    agent = Agent(
        user_id=owner.id,
        title_id=title.id,
        first_name="Admission",
        last_name="Test",
        code=f"admission-{suffix}",
        agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    connection = Connection(service_id=tool.id, agent_id=agent.id, active=True)
    db.add(connection)
    await db.flush()
    room = Room(
        connection_id=connection.id,
        external_id=f"legacy-room-{suffix}",
        label="Legacy room",
        conversation_type="text",
    )
    db.add(room)
    await db.flush()
    now = datetime.now(timezone.utc)
    original_timestamp = now - timedelta(hours=2)
    message = Message(
        id=uuid4(),
        connection_id=connection.id,
        service_id=tool.id,
        platform="nextcloud_talk",
        remote_message_id=f"legacy-{suffix}",
        direction="inbound",
        status="received",
        text="Legacy input",
        messenger_room_id=room.id,
        created_at=original_timestamp,
        last_error="Historical listener receipt",
        requester_user_id=owner.id,
    )
    outbound = Message(
        connection_id=connection.id, service_id=tool.id, platform="nextcloud_talk",
        remote_message_id=f"result-{suffix}", direction="outbound", status="received",
        messenger_room_id=room.id, created_at=original_timestamp,
    )
    already_keyed = Message(
        connection_id=connection.id, service_id=tool.id, platform="nextcloud_talk",
        remote_message_id=f"already-{suffix}", direction="inbound", status="admitted",
        messenger_room_id=room.id, created_at=original_timestamp,
    )
    archived = Message(
        connection_id=connection.id, service_id=tool.id, platform="nextcloud_talk",
        remote_message_id=f"archived-{suffix}", direction="inbound", status="received",
        messenger_room_id=room.id, created_at=original_timestamp, deleted_at=now,
    )
    db.add_all([message, outbound, already_keyed, archived])
    await db.flush()
    first = Task(
        label="Original admission",
        status=TaskStatus.SUCCESS,
        data={"message_id": str(message.id)},
        created_at=now - timedelta(hours=2) + timedelta(minutes=1),
        execution_result={"synthetic": "terminal result"},
        messenger_connection_id=connection.id,
        message_platform="nextcloud_talk",
        message_group_id=room.external_id,
    )
    duplicate = Task(
        label="Replay admission",
        status=TaskStatus.CREATE,
        data={"message_id": str(message.id), "synthetic": "retained snapshot"},
        created_at=now,
        lease_token=uuid4(), lease_owner="synthetic-worker", lease_expires_at=now,
        next_attempt_at=now, paused=True, feedback="Original feedback",
    )
    conversation_task = Task(
        label="Conversation replay task",
        status=TaskStatus.EXEC,
        created_at=now,
    )
    round_ = ConversationRound(
        room_id=room.id,
        language="fr",
        status="RUNNING",
        delivery_state="PENDING",
        attempt_count=1,
        created_at=now,
        lease_token=uuid4(), lease_owner="synthetic-worker", lease_expires_at=now,
    )
    completed = ConversationRound(
        room_id=room.id, status="SUCCEEDED", delivery_state="DELIVERED", created_at=now, finished_at=now,
    )
    prelinked = Task(
        label="Existing durable admission", status=TaskStatus.SUCCESS,
        data={"message_id": str(already_keyed.id)}, messenger_message_id=already_keyed.id,
        created_at=original_timestamp + timedelta(minutes=15),
    )
    older = Task(
        label="Older terminal evidence for an already linked admission", status=TaskStatus.SUCCESS,
        data={"message_id": str(already_keyed.id)}, created_at=original_timestamp + timedelta(minutes=5),
    )
    boundary = Task(
        label="Not a replay at exactly one hour", status=TaskStatus.EXEC,
        data={"message_id": str(message.id)}, created_at=original_timestamp + timedelta(hours=1),
    )
    db.add_all([first, duplicate, conversation_task, round_, completed, prelinked, older, boundary])
    await db.flush()
    db.add_all(
        [
            ConversationRoundMessage(
                round_id=round_.id,
                message_id=message.id,
                role="input",
                sequence=1,
            ),
            ConversationRoundAttempt(
                round_id=round_.id,
                attempt_number=1,
                worker_id="old-worker",
                lease_token=uuid4(),
                status="RUNNING",
            ),
            ConversationRoundMessage(
                round_id=round_.id, message_id=outbound.id, role="output", sequence=1, response_sequence=1,
            ),
            ConversationRoundMessage(
                round_id=completed.id, message_id=message.id, role="input", sequence=1, consumed_at=now,
            ),
            ConversationTaskLink(
                round_id=round_.id,
                task_id=conversation_task.id,
                action_key="legacy-replay",
            ),
            TaskAttempt(
                task_id=duplicate.id, attempt_number=1, phase="EXEC", status="WAITING_CHILDREN",
                worker_id="synthetic-worker", lease_token=uuid4(), error="Retained error", retryable=True,
            ),
            TaskAttempt(
                task_id=duplicate.id, attempt_number=2, phase="EXEC", status="SUCCESS",
                worker_id="synthetic-worker", lease_token=uuid4(), finished_at=now,
            ),
        ]
    )
    await db.commit()
    message_id = message.id
    transitions = SchemaTransitionSet(
        added_columns=frozenset({"tasks.messenger_message_id"})
    )
    no_cutover = SchemaTransitionSet(added_columns=frozenset({"tasks.feedback"}))
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    (action,) = registry.actions
    assert isinstance(action, DbAdminNativeAction)
    assert (action.key, action.phase, action.required) == (_CUTOVER, DbAdminPhase.AFTER_EXPAND, True)

    baseline = await _admission_state(db)
    assert await run_actions(registry, DbAdminPhase.AFTER_EXPAND, no_cutover) == ((), ())
    assert await _admission_state(db) == baseline
    assert await db.get(DbAdminActionRecord, _CUTOVER) is None

    oracle_clock = await db.scalar(select(func.now()))
    assert oracle_clock is not None
    await backfill_messenger_admissions(db, transitions)
    assert await legacy_messenger_admissions_are_closed(db, transitions)
    expected = _migration_clock(await _admission_state(db), oracle_clock)
    await db.rollback()
    assert await _admission_state(db) == baseline

    # Fail the last write, after replayed attempts and the Task key would
    # already have changed. The required receipt survives with no leaked writes.
    await db.execute(text(
        "ALTER TABLE public.messenger_messages ADD CONSTRAINT fixture_admission_failure "
        "CHECK (status <> 'admitted' OR remote_message_id NOT LIKE 'legacy-%')"
    ))
    await db.commit()
    (failure,), (issue,) = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, transitions)
    assert failure.status is DbAdminActionStatus.FAILED
    assert issue.fatal and "close historical Messenger journal admissions: SQLSTATE 23514" in issue.message
    assert await _admission_state(db) == baseline
    receipt = await db.get_one(DbAdminActionRecord, _CUTOVER)
    await db.refresh(receipt)
    assert (receipt.checksum, receipt.status) == (_CHECKSUM, "failed")

    await db.execute(text("ALTER TABLE public.messenger_messages DROP CONSTRAINT fixture_admission_failure"))
    await db.commit()
    (success,), issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, SchemaTransitionSet())
    assert success.status is DbAdminActionStatus.APPLIED and not issues
    await db.refresh(receipt)
    assert (receipt.checksum, receipt.status) == (_CHECKSUM, "applied")
    await db.refresh(message)
    await db.refresh(first)
    await db.refresh(duplicate)
    await db.refresh(conversation_task)
    await db.refresh(round_)

    assert message.status == "admitted"
    assert first.messenger_message_id == message_id
    assert duplicate.messenger_message_id is None
    assert duplicate.status is TaskStatus.ERROR
    assert duplicate.cancel_requested is True
    assert (duplicate.data or {}).get("quarantined_messenger_replay") is True
    assert conversation_task.status is TaskStatus.ERROR
    assert conversation_task.cancel_requested is True
    assert round_.status == "CANCELLED"
    assert round_.delivery_state == "SKIPPED"
    actual = await _admission_state(db)
    assert message.updated_at is not None
    assert _migration_clock(actual, message.updated_at) == expected

    (replay,), issues = await run_actions(registry, DbAdminPhase.AFTER_EXPAND, transitions)
    assert replay.status is DbAdminActionStatus.ALREADY_SATISFIED and not issues
    assert await _admission_state(db) == actual


@pytest.mark.asyncio
async def test_nextcloud_agent_identity_reconciliation_is_exact_and_idempotent(
    db: AsyncSession,
) -> None:
    suffix = uuid4().hex[:10]
    title = Title(label=f"Nextcloud identity {suffix}", gender="X")
    tool = Service(
        code=f"nextcloud-identity-{suffix}",
        label="Nextcloud Talk",
        description="",
        connection_schema={
            "params": {"nextcloud_login": {"type": "string"}},
        },
        messenger_config={
            "service": "nextcloud_talk",
            "param_map": {"login": "nextcloud_login"},
        },
    )
    db.add_all([title, tool])
    await db.flush()
    agents = [
        Agent(
            title_id=title.id,
            first_name=name,
            last_name="Test",
            code=f"{name.lower()}-identity-{suffix}",
            agent_driver="internal",
        )
        for name in ("Lyra", "Orion", "Ambiguous", "Duplicate")
    ]
    db.add_all(agents)
    await db.flush()
    connections = [
        Connection(service_id=tool.id, agent_id=agent.id, active=True)
        for agent in agents
    ]
    db.add_all(connections)
    await db.flush()
    db.add_all(
        [
            ConnectionParam(
                connection_id=connections[0].id,
                param_name="nextcloud_login",
                param_value="lyra",
            ),
            ConnectionParam(
                connection_id=connections[1].id,
                param_name="nextcloud_login",
                param_value="orion",
            ),
            ConnectionParam(
                connection_id=connections[2].id,
                param_name="nextcloud_login",
                param_value="shared-login",
            ),
            ConnectionParam(
                connection_id=connections[3].id,
                param_name="nextcloud_login",
                param_value="shared-login",
            ),
        ]
    )
    identities = [
        MessengerUser(
            service_id=tool.id,
            external_id="lyra",
            display_name="Lyra d'Exemple",
            agent_id=agents[1].id,
            is_ai=True,
        ),
        MessengerUser(
            service_id=tool.id,
            external_id="orion",
            display_name="Orion Test",
            agent_id=None,
            is_ai=False,
        ),
        MessengerUser(
            service_id=tool.id,
            external_id="unknown",
            display_name="Unknown",
            agent_id=agents[0].id,
            is_ai=True,
        ),
        MessengerUser(
            service_id=tool.id,
            external_id="shared-login",
            display_name="Ambiguous",
            agent_id=agents[2].id,
            is_ai=True,
        ),
    ]
    db.add_all(identities)
    await db.flush()

    first = await reconcile_nextcloud_agent_identities()
    await db.flush()

    assert first.users_scanned == 4
    assert first.links_created == 1
    assert first.links_corrected == 1
    assert first.links_cleared == 2
    assert identities[0].agent_id == agents[0].id
    assert identities[1].agent_id == agents[1].id
    assert identities[2].agent_id is None
    assert identities[3].agent_id is None

    second = await reconcile_nextcloud_agent_identities()
    await db.flush()

    assert second.users_scanned == 4
    assert second.links_created == 0
    assert second.links_corrected == 0
    assert second.links_cleared == 0
