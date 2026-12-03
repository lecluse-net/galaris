"""Verify durable unread initialization on preexisting Chat history."""

import pytest
from sqlalchemy import delete, text
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent import Agent, Title
from app.chat.dbadmin import register_dbadmin
from core.dbadmin import DbAdminActionStatus, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet
from core.dbadmin.actions import run_actions, stage_actions
from core.dbadmin.models import DbAdminActionRecord
from core.user import UserModel


_ACTION = "app.chat.baseline_durable_unread_state"
_CHECKSUM = "v1-backfill-authors-and-baseline-existing-room-history"
_PHASE = DbAdminPhase.AFTER_EXPAND
_ADDED_COLUMN = SchemaTransitionSet(
    added_columns=frozenset({"messenger_room_users.read_through_position"}),
)
_NO_DELTA = SchemaTransitionSet()


@pytest.mark.asyncio
async def test_dbadmin_baselines_old_chat_history_transactionally_without_reopening_on_later_sync(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_dbadmin(registry)
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _ACTION))
    await _insert_history(db)

    unrelated = SchemaTransitionSet(added_columns=frozenset({"messenger_messages.status"}))
    assert await run_actions(registry, _PHASE, unrelated) == ((), ())
    await stage_actions(registry, _ADDED_COLUMN)
    assert await run_actions(registry, DbAdminPhase.AFTER_DATASET, _ADDED_COLUMN) == ((), ())
    await db.execute(text("""
        ALTER TABLE public.messenger_room_users ADD CONSTRAINT synthetic_block_chat_baseline
        CHECK (read_through_position IS DISTINCT FROM 1003)
    """))
    await db.commit()

    results, issues = await run_actions(registry, _PHASE, _NO_DELTA)
    assert [(result.key, result.status) for result in results] == [
        (_ACTION, DbAdminActionStatus.FAILED),
    ]
    assert len(issues) == 1 and issues[0].fatal
    assert "synthetic_block_chat_baseline" in issues[0].message
    # A failure in the cursor write also rolls back the earlier sender write.
    assert (await _authors(db))["same-service"] is None
    assert await _cursors(db) == {"empty-room": None, "legacy-room": None,
                                 "other-room": 1, "read-ahead": 999_999}

    await db.execute(text("""
        ALTER TABLE public.messenger_room_users DROP CONSTRAINT synthetic_block_chat_baseline
    """))
    await db.commit()
    results, issues = await run_actions(registry, _PHASE, _NO_DELTA)
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert await _authors(db) == {
        "same-service": "resolved", "different-service": None, "explicit-sender": "explicit",
        "other-room": None,
    }
    assert await _cursors(db) == {"empty-room": None, "legacy-room": 1003,
                                 "other-room": 2000, "read-ahead": 999_999}
    receipt = await db.get(DbAdminActionRecord, _ACTION)
    assert receipt is not None and receipt.checksum == _CHECKSUM

    # A new incoming message after the migration must still be unread.
    await db.execute(text("""
        INSERT INTO public.messenger_messages (
            id, journal_position, connection_id, service_id, platform, remote_message_id,
            direction, messenger_room_id, sender_messenger_user_id
        )
        SELECT gen_random_uuid(), 1004, connection_id, service_id, platform, 'new-unread',
               direction, messenger_room_id, sender_messenger_user_id
          FROM public.messenger_messages WHERE remote_message_id = 'same-service'
    """))
    await db.commit()
    assert await run_actions(registry, _PHASE, _NO_DELTA) == ((), ())
    assert (await _cursors(db))["legacy-room"] == 1003


async def _insert_history(db: AsyncSession) -> None:
    manager = UserModel(email="chat-baseline-manager@example.test", hashed_password="unused", is_active=True)
    title = Title(label="Synthetic Chat title", gender="F")
    db.add_all([manager, title])
    await db.flush()
    agent = Agent(code="synthetic-chat-history", first_name="Synthetic", last_name="Chat",
                  title_id=title.id, user_id=manager.id)
    db.add(agent)
    await db.flush()
    await db.execute(text("""
        INSERT INTO public.services (code, label, description, connection_schema)
        VALUES ('synthetic_chat_history', 'Synthetic room history', '', '{}'),
               ('synthetic_other_history', 'Synthetic other History', '', '{}')
    """))
    await db.execute(text("""
        INSERT INTO public.connections (service_id, agent_id, active)
        SELECT id, :agent_id, false
          FROM public.services WHERE code = 'synthetic_chat_history'
    """), {"agent_id": agent.id})
    await db.execute(text("""
        INSERT INTO public.messenger_users (id, service_id, external_id)
        SELECT gen_random_uuid(), service.id, fixture.external_id
          FROM (VALUES
            ('synthetic_chat_history', 'resolved'),
            ('synthetic_chat_history', 'explicit'),
            ('synthetic_other_history', 'remote-only')
          ) fixture(code, external_id)
          JOIN public.services service ON service.code = fixture.code
    """))
    await db.execute(text("""
        INSERT INTO public.messenger_rooms (id, connection_id, external_id, label, conversation_type)
        SELECT gen_random_uuid(), connection.id, fixture.name, fixture.name, 'discussion'
          FROM (VALUES ('legacy-room'), ('other-room'), ('empty-room')) fixture(name)
          JOIN public.services service ON service.code = 'synthetic_chat_history'
          JOIN public.connections connection ON connection.service_id = service.id
    """))
    await db.execute(text("""
        INSERT INTO public.messenger_room_users (room_id, user_id, read_through_position, custom_label)
        SELECT room.id, member.id, fixture.cursor, fixture.label
          FROM (VALUES
            ('legacy-room', 'resolved', NULL, 'legacy-room'),
            ('legacy-room', 'explicit', 999999, 'read-ahead'),
            ('other-room', 'resolved', 1, 'other-room'),
            ('empty-room', 'resolved', NULL, 'empty-room')
          ) fixture(room_code, person, cursor, label)
          JOIN public.messenger_rooms room ON room.external_id = fixture.room_code
          JOIN public.connections connection ON connection.id = room.connection_id
          JOIN public.messenger_users member
            ON member.service_id = connection.service_id AND member.external_id = fixture.person
    """))
    await db.execute(text("""
        INSERT INTO public.messenger_messages (
            id, journal_position, connection_id, service_id, platform, remote_message_id,
            direction, messenger_room_id, sender_messenger_user_id, counts_as_unread, metadata
        )
        SELECT gen_random_uuid(), fixture.position, connection.id, connection.service_id, 'internal',
               fixture.remote_code, 'in', room.id, sender.id, fixture.counts_as_unread,
               jsonb_build_object('sender_id', fixture.observed)
          FROM (VALUES
            ('same-service', 'legacy-room', 1000, 'resolved', NULL, true),
            ('different-service', 'legacy-room', 1001, 'remote-only', NULL, true),
            ('explicit-sender', 'legacy-room', 1003, 'resolved', 'explicit', false),
            ('other-room', 'other-room', 2000, '', NULL, true)
          ) fixture(remote_code, room_code, position, observed, explicit, counts_as_unread)
          JOIN public.messenger_rooms room ON room.external_id = fixture.room_code
          JOIN public.connections connection ON connection.id = room.connection_id
          LEFT JOIN public.messenger_users sender
            ON sender.service_id = connection.service_id AND sender.external_id = fixture.explicit
    """))
    await db.commit()


async def _authors(db: AsyncSession) -> dict[str, str | None]:
    result = await db.execute(text("""
        SELECT message.remote_message_id, sender.external_id
          FROM public.messenger_messages message
          JOIN public.services service ON service.id = message.service_id
          LEFT JOIN public.messenger_users sender ON sender.id = message.sender_messenger_user_id
         WHERE service.code = 'synthetic_chat_history'
    """))
    return {remote: sender for remote, sender in result.tuples()}


async def _cursors(db: AsyncSession) -> dict[str, int | None]:
    result = await db.execute(text("""
        SELECT membership.custom_label, membership.read_through_position
          FROM public.messenger_room_users membership
          JOIN public.messenger_rooms room ON room.id = membership.room_id
          JOIN public.connections connection ON connection.id = room.connection_id
          JOIN public.services service ON service.id = connection.service_id
         WHERE service.code = 'synthetic_chat_history'
    """))
    return {label: cursor for label, cursor in result.tuples()}
