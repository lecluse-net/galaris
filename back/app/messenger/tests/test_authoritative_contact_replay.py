"""DbAdmin must not overwrite contact identities explicitly managed by their owner."""

from unittest.mock import AsyncMock
from uuid import UUID

import pytest
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.conversation import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.memory import (
    ContactCoordinates, ContactPhoneNumber, MemoryItem, MemoryPermissionError,
    MessengerContactIdentityInput, MessengerContactRecord, create_mail_contact, get_messenger_contact,
    update_messenger_contact,
)
from app.memory.service import assert_item_access
from app.messenger import dbadmin
from app.messenger.contact_memory import rebuild_messenger_contacts
from app.messenger.models import Message, MessengerUser, Room
from app.task import Task
from core.user import UserModel

from .test_contact_memory_native_reconcile import _handler, _instance_history, _message, _owner, _route


def _edit_identities(record: MessengerContactRecord) -> tuple[MessengerContactIdentityInput, ...]:
    return tuple(MessengerContactIdentityInput(
        id=alias.id, kind=alias.kind, namespace=alias.namespace, external_id=alias.external_id,
        display_name=alias.display_name, galaris_user_id=alias.galaris_user_id,
    ) for alias in record.identities)


@pytest.mark.asyncio
@pytest.mark.parametrize("case", [
    "manual", "mail-primary", "removed-channel-alias", "active-mixed-mail", "removed-active-mail-alias",
])
async def test_replay_preserves_the_explicit_private_roster_of_a_proven_account(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, case: str,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes = await _instance_history(db, "one_bot", "onebot", "one_bot")
    outsider = await _owner(db, "-outsider")
    user = UserModel(email="synthetic-manual-roster@example.org", hashed_password="synthetic", is_active=True)
    db.add(user)
    await db.flush()
    active_mail = case in {"active-mixed-mail", "removed-active-mail-alias"}
    mail_primary = active_mail or case == "mail-primary"
    mail_address = "strasse@bücher.example.org" if active_mail else "synthetic-primary-address@example.org"
    for _, identity, _ in scopes:
        identity.galaris_user_id = user.id
    if active_mail:
        mail = await _route(db, owner, "mail")
        raw_mail = '"Témoin synthétique" <Straße@xn--bcher-kva.example.org>'
        sender = MessengerUser(service_id=mail.service_id, external_id=raw_mail, galaris_user_id=user.id)
        db.add(sender)
        await db.flush()
        historical_mail = await _message(db, mail, "historical-mail-witness", user=raw_mail, sender=sender, platform="mail")
        scopes.append((mail, sender, historical_mail))
    await db.commit()

    if mail_primary:
        contact = await create_mail_contact(owner_agent_id=owner.id, display_name="Équipe manuelle", email=mail_address)
        chosen = (*_edit_identities(contact), MessengerContactIdentityInput(
            kind="galaris_user", namespace="galaris", external_id=str(user.id), galaris_user_id=user.id,
        ), *(MessengerContactIdentityInput(kind="messenger", namespace="one_bot", external_id=identity.external_id,
                                           display_name=f"Alias manuel {identity.external_id}")
             for _, identity, history in scopes if history.platform == "one_bot"))
    else:
        assert (await rebuild_messenger_contacts()).contacts_synced == 2
        initial = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == scopes[0][2].id))
        assert initial is not None
        contact = await get_messenger_contact(initial)
        assert contact is not None
        chosen = _edit_identities(contact)
    target = contact.memory_item_id
    edited = await update_messenger_contact(
        contact_item_id=target, display_name="Équipe manuelle Σς", identities=chosen, expected_identities=contact.identities,
        coordinates=ContactCoordinates(phone_numbers=[ContactPhoneNumber(number="+1 202 555 0101", label="Réception")]),
    )
    reference = await rebuild_messenger_contacts()
    assert reference.contacts_synced == reference.journal_rows_linked == len(scopes)
    primary = await db.get(MemoryItem, target, populate_existing=True)
    assert primary is not None
    assert primary.metadata_["messaging_id"] == ("mail" if mail_primary else "one_bot")

    removed_alias: tuple[str, str] | None = None
    if case == "removed-channel-alias":
        _, removed, _ = scopes[0]
        removed_alias = ("one_bot", removed.external_id)
    elif case == "removed-active-mail-alias":
        removed_alias = ("mail", mail_address)
    if removed_alias is not None:
        reduced = tuple(identity for identity in _edit_identities(edited)
                        if (identity.namespace, identity.external_id) != removed_alias)
        await update_messenger_contact(contact_item_id=target, display_name=None, identities=reduced,
                                       expected_identities=edited.identities)

    new: list[Message] = []
    first_room: Room | None = None
    for index, (route, identity, old) in enumerate(scopes):
        room = Room(connection_id=route.id, external_id="manual-history-room", label="Manual roster fixture",
                    conversation_type="text")
        db.add(room)
        await db.flush()
        if index == 0:
            first_room = room
        new.append(await _message(db, route, f"manual-replay-{index}", user=identity.external_id, sender=identity,
                                  name="Nom distant à ignorer", room=room, platform=old.platform, age=2))
    assert first_room is not None
    round_ = ConversationRound(room_id=first_room.id, status="COMPLETED")
    task = Task(label="Synthetic explicit roster Task", agent_id=owner.id, paused=True)
    db.add_all([round_, task])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_.id, message_id=new[0].id, role="input", sequence=1),
        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="explicit-contact-roster"),
    ])
    await db.commit()

    async def states() -> tuple[tuple[object, ...], ...]:
        # PostgreSQL row versions protect immutability even against no-op UPDATEs.
        queries = (
            "SELECT xmin::text, to_jsonb(item) FROM public.memory_items item WHERE id=:id",
            "SELECT xmin::text, to_jsonb(source) FROM public.memory_sources source WHERE item_id=:id ORDER BY id",
            "SELECT xmin::text, to_jsonb(revision) FROM public.memory_revisions revision WHERE item_id=:id ORDER BY id",
            "SELECT xmin::text, to_jsonb(alias) FROM public.memory_contact_identities alias WHERE contact_item_id=:id ORDER BY id",
        )
        rows: list[tuple[object, ...]] = []
        for query in queries:
            rows.append(tuple((await db.execute(text(query), {"id": target})).all()))
        return tuple(rows)

    async def links(expected: UUID | None) -> None:
        for _, _, old in scopes:
            assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == old.id)) == target
        for latest in new:
            assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == latest.id)) == expected
        assert await db.scalar(select(ConversationRound.contact_memory_item_id).where(ConversationRound.id == round_.id)) == expected
        assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == expected
        assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) == target

    snapshot = await states()
    await links(None)
    fallback = AsyncMock(side_effect=AssertionError("Explicit witnessed contact must finish natively"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    if removed_alias is not None:
        assert await dbadmin._native_contact_replay() is None
        await links(None)
        assert await states() == snapshot
        fallback.assert_not_awaited()
        return

    legacy = await rebuild_messenger_contacts()
    assert legacy.contacts_synced == len(scopes) and legacy.journal_rows_linked == 2 * len(scopes) and legacy.tasks_linked == 1
    await links(target)
    assert await states() == snapshot
    await db.execute(update(Message).where(Message.id.in_([row.id for row in new])).values(contact_memory_item_id=None))
    await db.execute(update(ConversationRound).where(ConversationRound.id == round_.id).values(contact_memory_item_id=None))
    await db.execute(update(Task).where(Task.id == task.id).values(contact_memory_item_id=None))
    await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_explicit_roster_task "
                          "CHECK (label <> 'Synthetic explicit roster Task' OR contact_memory_item_id IS NULL)"))
    await db.commit()
    with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514"):
        await entry.handler(db)
    await links(None)
    assert await states() == snapshot
    await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_explicit_roster_task"))
    await db.commit()
    assert await dbadmin._native_contact_replay() == legacy
    await links(target)
    assert await states() == snapshot
    await entry.handler(db)
    await links(target)
    assert await states() == snapshot
    item = await db.get(MemoryItem, target, populate_existing=True)
    assert item is not None and (await assert_item_access(item, owner.id)).can_read
    with pytest.raises(MemoryPermissionError):
        await assert_item_access(item, outsider.id)
    fallback.assert_not_awaited()
