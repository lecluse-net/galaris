"""Exercise the ordered hybrid contact reconciler on isolated PostgreSQL."""

from datetime import datetime, timezone
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.connection import Connection, ConnectionParam
from app.memory import (
    ContactCoordinates, ContactPhoneNumber, ContactPostalAddress, MemoryItem, MemoryPermissionError,
    MemorySource, create_mail_contact, get_messenger_contact, merge_messenger_contacts, update_messenger_contact,
)
from app.memory.service import assert_item_access
from app.messenger import dbadmin
from app.messenger.contact_memory import rebuild_messenger_contacts
from app.messenger.models import Message, MessengerUser, Room
from app.conversation import ConversationRound, ConversationRoundMessage, ConversationTaskLink
from app.services import ServiceModel
from app.task import Task
from core.dbadmin import DbAdminRegistry, DbAdminReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel
from modules import load_dbadmin_contributions


_OPAQUE_CHANNELS = frozenset({"nextcloud_talk", "one_bot", "whatsapp"})


async def _owner(db: AsyncSession, suffix: str = "") -> Agent:
    user = UserModel(email=f"messenger-replay{suffix}@example.test", hashed_password="synthetic", is_active=True)
    title = Title(label=f"Messenger replay synthetic Agent{suffix}", gender="X")
    db.add_all([user, title])
    await db.flush()
    agent = Agent(user_id=user.id, title_id=title.id, first_name="Matrix", last_name="Synthetic",
                  code=f"synthetic-contact-replay{suffix}")
    db.add(agent)
    await db.flush()
    return agent


async def _route(
    db: AsyncSession, owner: Agent, kind: str, *, identity_param: str | None = None,
    canonical_param: str = "user_id",
) -> Connection:
    messenger_config: dict[str, object] = {"service": kind}
    if identity_param is not None and identity_param != canonical_param:
        messenger_config["param_map"] = {canonical_param: identity_param}
    service = ServiceModel(code=f"synthetic-replay-{kind}", label="Synthetic replay", description="",
                           messenger_config=messenger_config, connection_schema={})
    db.add(service)
    await db.flush()
    route = Connection(agent_id=owner.id, service_id=service.id, active=True)
    db.add(route)
    await db.flush()
    return route


async def _message(db: AsyncSession, route: Connection, key: str, *, name: str = "Example", age: int = 0,
                   room: Room | None = None, sender: MessengerUser | None = None,
                   user: str | None = None, outbound: bool = False, platform: str = "matrix") -> Message:
    message = Message(
        connection_id=route.id, service_id=route.service_id, platform=platform, remote_message_id=key,
        direction="outbound" if outbound else "inbound", user_id=None if outbound else user or f"@{key}:example.test",
        messenger_room_id=room.id if room is not None else None, messenger_user_id=sender.id if sender is not None else None,
        text="Synthetic historic dialogue", metadata_={"sender_display_name": name},
        created_at=datetime(2020 + age, 1, 1, tzinfo=timezone.utc),
    )
    db.add(message)
    await db.flush()
    return message


def _handler(*, extended: bool = False, telegram: bool = False, opaque: bool = False, proven: bool = False) -> DbAdminReconciler:
    feature = (RuntimeFeature.MESSENGER_PROVEN_INSTANCE_CONTACT_REPLAY if proven else
               RuntimeFeature.MESSENGER_OPAQUE_CONTACT_REPLAY if opaque else
               RuntimeFeature.MESSENGER_TELEGRAM_CONTACT_REPLAY if telegram else
               RuntimeFeature.MESSENGER_MAIL_CONTACT_REPLAY if extended else RuntimeFeature.MESSENGER_CONTACT_REPLAY)
    if runtime_binary(feature) is None:
        pytest.skip("This packaged runtime predates native contact replay")
    registry = DbAdminRegistry()
    load_dbadmin_contributions(registry)
    entry = next(item for item in registry.reconcilers if item.key == "app.messenger.contact_memory")
    assert isinstance(entry, DbAdminReconciler)
    assert entry.depends_on == ("app.memory.source_projections", "app.messenger.agent_identities")
    return entry


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "kind,declared_kind,canonical_param,identity_param,raw_id,former,ambiguous_raw",
    [
        ("matrix", "matrix", "user_id", "user_id", "@human:example.test", "@former:example.test", "@ambiguous:example.test"),
        ("mail", "mail", "user_id", "user_id", "Human@Example.org", "Former@Example.org", "AMBIGUOUS@EXAMPLE.ORG"),
        ("telegram", "telegram", "user_id", "bot_account", "4294967337", "4294967341", "4294967343"),
        ("nextcloud_talk", "messenger.talk", "login", "login", "CaseSensitive", "FormerAccount", "BotAccount"),
        ("nextcloud_talk", "Nextcloud-Talk", "login", "account_login", "CaseSensitive", "FormerAccount", "BotAccount"),
        ("one_bot", "onebot", "user_id", "user_id", "OneBot-Human", "OneBot-Former", "OneBot-Bot"),
        ("whatsapp", "wa", "user_id", "user_id", "15550000101", "15550000102", "15550000103"),
    ],
)
async def test_registered_cohort_owns_current_contacts_and_retries_after_rollback(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, kind: str, declared_kind: str,
    canonical_param: str, identity_param: str, raw_id: str, former: str, ambiguous_raw: str,
) -> None:
    entry = _handler(extended=kind == "mail", telegram=kind == "telegram", opaque=kind in _OPAQUE_CHANNELS)
    db = dbadmin_db
    owner = await _owner(db)
    route = await _route(db, owner, declared_kind, identity_param=identity_param, canonical_param=canonical_param)
    room = Room(connection_id=route.id, label="Synthetic room", external_id="room", conversation_type="text")
    db.add(room)
    await db.flush()
    newest_name = "Élodie [Straße]" if kind != "matrix" else "Newest [display]"
    old = await _message(db, route, "old", name="Earlier", room=room, user=raw_id, platform=kind)
    latest = await _message(db, route, "new", name=newest_name, age=1, room=room, user=raw_id, platform=kind)
    outbound = await _message(db, route, "output", room=room, outbound=True, platform=kind)
    archived = MessengerUser(service_id=route.service_id, external_id=former, is_ai=True,
                             deleted_at=datetime(2021, 1, 1, tzinfo=timezone.utc))
    db.add(archived)
    await db.flush()
    ignored = await _message(db, route, "former", sender=archived, user=archived.external_id, platform=kind)
    ambiguous = await _message(db, route, "ambiguous", user=ambiguous_raw, platform=kind)
    peer = Agent(user_id=owner.user_id, title_id=owner.title_id, first_name="Peer", last_name="Synthetic", code="synthetic-other-contact-replay")
    db.add(peer)
    await db.flush()
    peer_route = Connection(agent_id=peer.id, service_id=route.service_id, active=False)
    db.add(peer_route)
    await db.flush()
    configured = "ambiguous@example.org" if kind == "mail" else ambiguous.user_id
    db.add_all([ConnectionParam(connection_id=id_, param_name=identity_param, param_value=configured)
                for id_ in (route.id, peer_route.id)])
    round_ = ConversationRound(room_id=room.id, status="COMPLETED")
    task = Task(label="Synthetic last linkage", agent_id=owner.id, paused=True)
    db.add_all([round_, task])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_.id, message_id=latest.id, role="input", sequence=1),
        ConversationRoundMessage(round_id=round_.id, message_id=outbound.id, role="output", sequence=1, response_sequence=1),
        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="synthetic-contact-replay"),
    ])
    await db.commit()
    legacy = AsyncMock(side_effect=AssertionError("No legacy execution after native dispatch"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_replay_final_write "
                          "CHECK (label <> 'Synthetic last linkage' OR contact_memory_item_id IS NULL)"))
    await db.commit()
    with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514") as failure:
        await entry.handler(db)
    assert "Synthetic last linkage" not in str(failure.value)
    assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) is None
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == latest.id)) is None
    await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_replay_final_write"))
    await db.commit()

    await entry.handler(db)
    item = await db.scalar(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id))
    assert item is not None and item.metadata_["display_name"] == newest_name
    assert item.metadata_["messaging_id"] == kind
    assert item.metadata_["user_id"] == ("human@example.org" if kind == "mail" else raw_id)
    assert item.memory_content is None and item.memory_media_type == "application/json"
    assert (await assert_item_access(item, owner.id)).can_read
    with pytest.raises(MemoryPermissionError):
        await assert_item_access(item, peer.id)
    for msg in (old, latest, outbound):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == msg.id)) == item.id
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == ignored.id)) is None
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == ambiguous.id)) is None
    assert await db.scalar(select(ConversationRound.contact_memory_item_id).where(ConversationRound.id == round_.id)) == item.id
    assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == item.id
    pinned: UUID = item.id
    await entry.handler(db)
    assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) == pinned
    assert await db.scalar(select(MemoryItem.memory_revision).where(MemoryItem.id == pinned)) == 1
    if kind in _OPAQUE_CHANNELS:
        # A Connection has no mutable name. Its visible name is the owning
        # Service's code/label. Renaming that Service must preserve the stable
        # connection, contact and entire historical provenance row.
        async def projection_snapshot() -> tuple[object, ...]:
            source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == pinned)
                                       .execution_options(populate_existing=True))).one()
            return (source.id, source.source_kind, source.source_ref, source.excerpt, source.content_hash,
                    dict(source.metadata_), source.created_at)

        baseline = await projection_snapshot()
        service = await db.get(ServiceModel, route.service_id)
        assert service is not None
        service.code = "synthetic-renamed-contact-route"
        service.label = "Renamed contact route"
        await db.commit()
        await entry.handler(db)
        assert await db.scalar(select(Connection.service_id).where(Connection.id == route.id)) == service.id
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == old.id)) == pinned
        assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == pinned
        assert await db.scalar(select(MemoryItem.memory_revision).where(MemoryItem.id == pinned)) == 1
        assert await projection_snapshot() == baseline
    legacy.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("kind,name,address", [
    ("matrix", "Example [Lab]", "@synthetic:example.test"),
    ("matrix", "Élodie İstanbul Σς Straße", "@synthetic:example.test"),
    ("matrix", {"aa": ["J'ai", None, True, 0.00001], "b": "œ\u00a0字"}, "@synthetic:example.test"),
    ("matrix", 2**80, "@synthetic:example.test"),
    ("matrix", [], "@synthetic:example.test"),
    ("matrix", True, "@synthetic:example.test"),
    ("mail", "Élodie İstanbul Σς Straße", "Synthetic+Test@EXAmple.ORG"),
    ("mail", "Élodie İstanbul Σς Straße", "\"Synthetic Mail\" <Straße@xn--bcher-kva.example.org>"),
    ("mail", "Previous spelling", "Cafe\u0301@bücher。example.org"),
    ("telegram", "Élodie İstanbul Σς Straße", "4294967337"),
    ("nextcloud_talk", "Élodie İstanbul Σς Straße", "CaseSensitive"),
    ("one_bot", "Élodie İstanbul Σς Straße", "OneBot-Human"),
    ("whatsapp", "Élodie İstanbul Σς Straße", "15550000101"),
])
async def test_replay_matches_python_projection_and_counts(dbadmin_db: AsyncSession, kind: str, name: object, address: str) -> None:
    _handler(extended=kind == "mail" or not str(name).isascii(), telegram=kind == "telegram", opaque=kind in _OPAQUE_CHANNELS)
    db = dbadmin_db
    owner = await _owner(db)
    route = await _route(db, owner, kind)
    for age in range(2):
        message = await _message(db, route, f"release-{age}", user=address, age=age, platform=kind)
        message.metadata_ = {"sender_display_name": name}
    await db.commit()

    async def contact() -> MemoryItem:
        item = await db.scalar(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id))
        assert item is not None
        return item

    def fields(item: MemoryItem) -> tuple[object, ...]:
        return (item.managed_source_ref, item.search_title, item.memory_content, item.memory_media_type,
                item.memory_content_hash, item.memory_size_bytes, item.search_text, item.keywords,
                item.metadata_, item.semantic_fingerprint, item.memory_revision)

    async def provenance(item: MemoryItem) -> tuple[object, ...]:
        source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item.id))).one()
        return source.source_kind, source.source_ref, source.excerpt, source.content_hash, source.metadata_

    expected = await rebuild_messenger_contacts()
    reference = await contact()
    expected_fields = fields(reference)
    expected_provenance = await provenance(reference)
    await db.execute(delete(MemoryItem).where(MemoryItem.id == reference.id))
    await db.commit()
    native = await dbadmin._native_contact_replay()
    assert native is not None
    assert native == expected
    actual = await contact()
    assert fields(actual) == expected_fields
    assert await provenance(actual) == expected_provenance


@pytest.mark.asyncio
async def test_replay_preserves_the_historical_display_and_manual_override(dbadmin_db, monkeypatch):
    entry = _handler()
    db = dbadmin_db
    owner = await _owner(db)
    route = await _route(db, owner, "matrix")
    address = "@fixture-display:example.test"
    first = await _message(db, route, "legacy-display", user=address)
    await db.commit()
    assert (await rebuild_messenger_contacts()).contacts_synced == 1
    contact_id = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == first.id))
    assert contact_id is not None
    current = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert current is not None
    historical = {
        **current.metadata_,
        "display_name": {"aa": ["Source", True, None], "b": "é\u00a0字"},
        "display_name_override": {"second": ["J'ai", 0.00001], "x": False},
        "fixture_precision": {"count": 2**80 + 1},
    }
    current.metadata_ = historical
    newest = await _message(db, route, "blank-display", user=address, name="   ", age=2)
    newest_id = newest.id
    await db.commit()

    assert (await rebuild_messenger_contacts()).contacts_synced == 1
    expected = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert expected is not None
    reference = (dict(expected.metadata_), expected.search_title, expected.memory_content_hash, expected.search_text, expected.keywords)
    assert reference[0]["display_name"] == r"{'b': 'é\xa0字', 'aa': ['Source', True, None]}"
    assert reference[0]["display_name_override"] == """{'x': False, 'second': ["J'ai", 1e-05]}"""
    expected.metadata_ = historical
    await db.execute(update(Message).where(Message.id == newest_id).values(contact_memory_item_id=None))
    await db.commit()
    legacy = AsyncMock(side_effect=AssertionError("Structured display metadata is now handled in Rust"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    await entry.handler(db)
    actual = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert actual is not None
    assert (actual.metadata_, actual.search_title, actual.memory_content_hash, actual.search_text, actual.keywords) == reference
    assert actual.metadata_["fixture_precision"] == {"count": 2**80 + 1}
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == newest_id)) == contact_id
    revision = actual.memory_revision
    await entry.handler(db)
    replayed = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert replayed is not None and replayed.memory_revision == revision
    legacy.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("policy", ["local", "inherited", "forced", "local_overrides"])
async def test_canonical_mail_aliases_cannot_become_human_contacts(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, policy: str,
) -> None:
    entry = _handler(extended=True)
    db = dbadmin_db
    owner = await _owner(db)
    route = await _route(db, owner, "mail")
    service = await db.get(ServiceModel, route.service_id)
    assert service is not None
    account = "Straße@xn--bcher-kva.example.org"
    if policy != "local":
        service.connection_schema = {"params": {"user_id": {"type": "string"}}}
        service.global_params = {"user_id": {"value": account, "forced": policy == "forced"}}
    if policy != "inherited":
        db.add(ConnectionParam(connection_id=route.id, param_name="user_id",
            param_value=account if policy == "local" else "other@example.org"))
    aliases = [
        await _message(db, route, "account-old", user="strasse@bücher.example.org", platform="mail"),
        await _message(db, route, "account-new", user="Fixture <STRASSE@bücher.example.org>", age=2, platform="mail"),
    ]
    unrelated = await _message(db, route, "normal-sender", user="person@bücher.example.org", age=1, platform="mail")
    invalid = await _message(db, route, "invalid-address", user="person@🧪.example.org", platform="mail")
    await db.commit()
    legacy = AsyncMock(side_effect=AssertionError("Canonical Mail replay has no compatibility effect"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    await entry.handler(db)
    await entry.handler(db)
    legacy.assert_not_awaited()
    # With a local override this address is not the configured account.
    # The latest spelling owns the observation and the older alias is not
    # expanded to other journal rows merely because its roster key matches.
    linked = [await db.scalar(select(Message.contact_memory_item_id).where(Message.id == msg.id)) for msg in aliases]
    assert linked[0] is None
    assert (linked[1] is not None) is (policy == "local_overrides")
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == unrelated.id)) is not None
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == invalid.id)) is None
    projections = (await db.scalars(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id))).all()
    expected = {"person@bücher.example.org"}
    if policy == "local_overrides":
        expected.add("strasse@bücher.example.org")
    assert {item.metadata_["user_id"] for item in projections} == expected
    assert all(item.memory_revision == 1 for item in projections)


@pytest.mark.asyncio
async def test_replay_preserves_manually_edited_contact_coordinates_and_search(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
) -> None:
    entry = _handler()
    db = dbadmin_db
    owner = await _owner(db)
    route = await _route(db, owner, "matrix")
    address = "@fixture-coordinates:example.test"
    first = await _message(db, route, "previous-name", name="Former name", user=address)
    await db.commit()
    assert (await rebuild_messenger_contacts()).contacts_synced == 1
    contact_id = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == first.id))
    assert contact_id is not None
    coordinates = ContactCoordinates(
        phone_numbers=[ContactPhoneNumber(number="+1 202 555 0101", country="US", label="Réception")],
        postal_addresses=[ContactPostalAddress(street="1 [Studio]", city="Example", postal_code="00000")],
    )
    await update_messenger_contact(contact_item_id=contact_id, display_name="Équipe manuelle", coordinates=coordinates)
    old = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert old is not None
    before = old.memory_content_hash, old.search_text, old.keywords
    assert "Réception" in old.search_text and "1 [Studio]" in old.search_text
    newest = await _message(db, route, "new-name", name="Latest remote name", user=address, age=2)
    newest_id = newest.id
    await db.commit()
    legacy = AsyncMock(side_effect=AssertionError("Typed Memory coordinates no longer delegate"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    await entry.handler(db)
    current = await db.get(MemoryItem, contact_id, populate_existing=True)
    assert current is not None
    assert current.metadata_["display_name"] == "Latest remote name"
    assert current.metadata_["display_name_override"] == "Équipe manuelle"
    assert current.metadata_["coordinates"] == coordinates.model_dump()
    assert (current.memory_content_hash, current.search_text, current.keywords) == before
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == newest_id)) == contact_id
    revision = current.memory_revision
    await entry.handler(db)
    assert (await db.get(MemoryItem, contact_id, populate_existing=True)).memory_revision == revision
    legacy.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("first,second,channel", [
    ("one_bot", "onebot", "one_bot"),
    ("messenger.talk", "Nextcloud-Talk", "nextcloud_talk"),
])
async def test_instance_local_contact_is_not_admitted_across_distinct_services(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, first: str, second: str, channel: str,
) -> None:
    entry = _handler(opaque=True)
    db = dbadmin_db
    owner = await _owner(db)
    unrelated = await _route(db, owner, "matrix")
    admitted = await _message(db, unrelated, "admitted-before-ambiguity", age=2)
    older = await _route(db, owner, first)
    earlier = await _message(db, older, "earlier-instance", user="CaseSensitive", platform=channel)
    # A disabled historical route still has a contact address space. The
    # stable Memory reference alone cannot say which Service owns the ID.
    older.active = False
    newer = await _route(db, owner, second)
    latest = await _message(db, newer, "newer-instance", user="CaseSensitive", platform=channel, age=1)
    await db.commit()

    assert await dbadmin._native_contact_replay() is None
    assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) is None
    for msg in (admitted, earlier, latest):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == msg.id)) is None
    fallback = AsyncMock()
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    await entry.handler(db)
    fallback.assert_awaited_once_with(db)


type _RouteEvidence = tuple[Connection, MessengerUser, Message]
type _PinnedProvenance = tuple[UUID, str, str | None, str | None, dict[str, object]]


async def _instance_history(
    db: AsyncSession, first: str, second: str, channel: str,
) -> tuple[Agent, list[_RouteEvidence]]:
    owner = await _owner(db)
    scopes: list[_RouteEvidence] = []
    for kind, external in ((first, "local-alpha"), (second, "local-beta")):
        route = await _route(db, owner, kind)
        identity = MessengerUser(service_id=route.service_id, external_id=external)
        db.add(identity)
        await db.flush()
        historical = await _message(db, route, f"historic-{external}", name=f"Former {external}",
                                    user=external, sender=identity, platform=channel)
        scopes.append((route, identity, historical))
    await db.commit()
    return owner, scopes


async def _instance_evidence(
    db: AsyncSession, first: str, second: str, channel: str, *, linked_humans: bool = False,
) -> tuple[Agent, list[_RouteEvidence], list[UUID]]:
    owner, scopes = await _instance_history(db, first, second, channel)
    if linked_humans:
        await _attach_distinct_galaris_accounts(db, scopes)
    # Produce real legacy roster, canonical provenance and pinned journal
    # rows using the SQLAlchemy owner, not manufactured new permissions.
    assert (await rebuild_messenger_contacts()).contacts_synced == 2
    ids: list[UUID] = []
    for _, _, message in scopes:
        item = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == message.id))
        assert item is not None
        ids.append(item)
    assert ids[0] != ids[1]
    return owner, scopes, ids


async def _attach_distinct_galaris_accounts(db: AsyncSession, scopes: list[_RouteEvidence]) -> None:
    for _, sender, _ in scopes:
        human = UserModel(email=f"synthetic-{sender.external_id}@example.org", hashed_password="synthetic", is_active=True)
        db.add(human)
        await db.flush()
        sender.galaris_user_id = human.id
    await db.commit()


@pytest.mark.asyncio
@pytest.mark.parametrize("first,second,channel", [
    pytest.param("one_bot", "onebot", "one_bot", id="onebot"),
    pytest.param("messenger.talk", "Nextcloud-Talk", "nextcloud_talk", id="nextcloud"),
])
async def test_shared_witnessed_account_matches_legacy_contact_and_winning_connection(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, first: str, second: str, channel: str,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner = await _owner(db)
    outsider = await _owner(db, "-outsider")
    account = UserModel(email="synthetic-witnessed-human@example.org", hashed_password="synthetic", is_active=True)
    db.add(account)
    await db.flush()
    routes: list[tuple[Connection, MessengerUser, Room, Message, Task]] = []
    raw = "instance-shared-fixture"
    for age, protocol in enumerate((first, second)):
        route = await _route(db, owner, protocol)
        sender = MessengerUser(service_id=route.service_id, external_id=raw, galaris_user_id=account.id)
        room = Room(connection_id=route.id, external_id="same-external-room", label="Separate service rooms",
                    conversation_type="text")
        db.add_all([sender, room])
        await db.flush()
        message = await _message(db, route, f"account-witness-{age}", user=raw, sender=sender, room=room, age=age,
                                 name=f"Fixture name {age}", platform=channel)
        round_ = ConversationRound(room_id=room.id, status="COMPLETED")
        task = Task(label=f"Synthetic shared witness Task {age}", agent_id=owner.id, paused=True)
        db.add_all([round_, task])
        await db.flush()
        db.add_all([
            ConversationRoundMessage(round_id=round_.id, message_id=message.id, role="input", sequence=1),
            ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="shared-witness-observation"),
        ])
        routes.append((route, sender, room, message, task))
    await db.commit()

    async def links() -> list[tuple[UUID | None, UUID | None]]:
        return [(await db.scalar(select(Message.contact_memory_item_id).where(Message.id == message.id)),
                 await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)))
                for _, _, _, message, task in routes]

    async def publication() -> tuple[UUID, UUID, tuple[object, ...], dict[str, object]]:
        item = (await db.scalars(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id)
                                 .execution_options(populate_existing=True))).one()
        assert item is not None and item.owner_agent_id == owner.id and item.owner_user_id is None
        assert (await assert_item_access(item, owner.id)).can_read
        with pytest.raises(MemoryPermissionError):
            await assert_item_access(item, outsider.id)
        contact = await get_messenger_contact(item.id)
        assert contact is not None
        assert {(alias.namespace, alias.external_id, alias.galaris_user_id) for alias in contact.identities} == {
            (channel, raw, None), ("galaris", str(account.id), account.id),
        }
        identities = {(alias.namespace, alias.external_id, alias.display_name) for alias in contact.identities}
        source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item.id)
                                   .execution_options(populate_existing=True))).one()
        assert source.source_ref == item.managed_source_ref and source.content_hash == item.memory_content_hash
        assert source.metadata_["galaris_user_id"] == account.id
        return (item.id, source.id, (item.search_title, item.memory_content_hash, item.memory_content, item.memory_revision,
                                    source.source_kind, source.source_ref, source.excerpt, identities), dict(source.metadata_))

    async def add_next_winner() -> Message:
        route, sender, room, _, _ = routes[0]
        result = await _message(db, route, "new-winner", user=raw, sender=sender, room=room, age=2,
                                name="Latest shared fixture", platform=channel)
        await db.commit()
        return result

    async def assert_unprojected() -> None:
        assert await links() == [(None, None), (None, None)]
        assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) is None
        assert await db.scalar(text("SELECT count(*) FROM public.memory_contact_identities WHERE owner_agent_id=:owner"),
                               {"owner": owner.id}) == 0

    legacy = await rebuild_messenger_contacts()
    assert legacy.contacts_synced == legacy.journal_rows_linked == legacy.conversation_rounds_linked == legacy.tasks_linked == 1
    item, source_id, expected, creation_metadata = await publication()
    assert await links() == [(None, None), (item, item)]
    legacy_latest = await add_next_winner()
    legacy_promoted = await rebuild_messenger_contacts()
    assert legacy_promoted.contacts_synced == legacy_promoted.conversation_rounds_linked == legacy_promoted.tasks_linked == 1
    assert legacy_promoted.journal_rows_linked == 2
    legacy_item, legacy_source, expected_promotion, promotion_metadata = await publication()
    assert (legacy_item, legacy_source) == (item, source_id)
    assert await links() == [(item, item), (item, item)]
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == legacy_latest.id)) == item
    await db.execute(delete(Message).where(Message.id == legacy_latest.id))
    await db.execute(delete(MemoryItem).where(MemoryItem.id == item))
    await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_shared_contact_final_write "
                          "CHECK (label <> 'Synthetic shared witness Task 1' OR contact_memory_item_id IS NULL)"))
    await db.commit()
    await assert_unprojected()

    fallback = AsyncMock(side_effect=AssertionError("Shared witnessed contact must finish natively"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514"):
        await entry.handler(db)
    await assert_unprojected()
    await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_shared_contact_final_write"))
    await db.commit()
    assert await dbadmin._native_contact_replay() == legacy
    native_item, native_source, actual, actual_metadata = await publication()
    assert (actual, actual_metadata) == (expected, creation_metadata)
    assert await links() == [(None, None), (native_item, native_item)]
    await entry.handler(db)
    assert await publication() == (native_item, native_source, actual, actual_metadata)

    # A later message switches the winning Connection. Legacy replay links
    # that scope and does not retract the previous winner's existing links.
    latest = await add_next_winner()
    assert await dbadmin._native_contact_replay() == legacy_promoted
    promoted_item, promoted_source, promoted, promoted_metadata = await publication()
    assert promoted_item == native_item and promoted_source == native_source
    assert promoted == expected_promotion
    assert promoted[0] == "Contact — Latest shared fixture" and promoted[3] == 2
    loaded = await db.get(MemoryItem, native_item, populate_existing=True)
    assert loaded is not None and loaded.filename == f"messenger-contact-{promoted[5]}.json"
    # The legacy projector echoes this generated item filename on updates;
    # the native projector preserves the source's original shape.
    assert "memory_filename" not in promoted_metadata
    assert promotion_metadata == {**promoted_metadata, "memory_filename": loaded.filename}
    assert await links() == [(native_item, native_item), (native_item, native_item)]
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == latest.id)) == native_item
    await entry.handler(db)
    assert await publication() == (promoted_item, promoted_source, promoted, promoted_metadata)
    fallback.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("linked_humans", [False, True], ids=["unlinked-accounts", "distinct-galaris-accounts"])
@pytest.mark.parametrize("first,second,channel", [
    pytest.param("one_bot", "onebot", "one_bot", id="onebot"),
    pytest.param("messenger.talk", "Nextcloud-Talk", "nextcloud_talk", id="nextcloud"),
])
async def test_first_contacts_from_distinct_witnessed_instances_match_python(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, first: str, second: str, channel: str, linked_humans: bool,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes = await _instance_history(db, first, second, channel)
    if linked_humans:
        await _attach_distinct_galaris_accounts(db, scopes)
    route, identity, history = scopes[1]
    room = Room(connection_id=route.id, label="Private instance", external_id="room", conversation_type="text")
    db.add(room)
    await db.flush()
    newest = await _message(db, route, "newest", name="Current remote name", age=2, room=room,
                            user=identity.external_id, sender=identity, platform=channel)
    round_ = ConversationRound(room_id=room.id, status="COMPLETED")
    task = Task(label="Synthetic first-contact Task", agent_id=owner.id, paused=True)
    db.add_all([round_, task])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_.id, message_id=newest.id, role="input", sequence=1),
        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="late-first-contact-projection"),
    ])
    await db.commit()

    async def links() -> list[UUID | None]:
        return [await db.scalar(select(Message.contact_memory_item_id).where(Message.id == row.id))
                for row in [scopes[0][2], history, newest]]

    async def snapshot() -> tuple[list[UUID], list[tuple[object, ...]]]:
        ids: list[UUID] = []
        snapshots: list[tuple[object, ...]] = []
        for connection, sender, row in scopes:
            item_id = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == row.id))
            assert item_id is not None
            item = await db.get(MemoryItem, item_id, populate_existing=True)
            assert item is not None and item.owner_agent_id == owner.id and item.owner_user_id is None
            assert (await assert_item_access(item, owner.id)).can_read
            contact = await get_messenger_contact(item_id)
            expected_identities: set[tuple[str, str, int | None]] = {(channel, sender.external_id, None)}
            if linked_humans:
                human = sender.galaris_user_id
                assert human is not None
                expected_identities.add(("galaris", str(human), human))
            assert contact is not None
            assert {(alias.namespace, alias.external_id, alias.galaris_user_id) for alias in contact.identities} == expected_identities
            source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item_id)
                                       .execution_options(populate_existing=True))).one()
            assert source.source_ref == item.managed_source_ref and source.content_hash == item.memory_content_hash
            assert source.metadata_["user_id"] == sender.external_id
            assert row.connection_id == connection.id and row.service_id == connection.service_id == sender.service_id
            ids.append(item_id)
            snapshots.append((item.managed_source_ref, item.memory_content, item.memory_revision, item.metadata_,
                              source.source_kind, source.source_ref, source.content_hash, source.metadata_))
        assert ids[0] != ids[1]
        assert await links() == [ids[0], ids[1], ids[1]]
        assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == ids[1]
        return ids, snapshots

    async def assert_unprojected() -> None:
        assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) is None
        assert await links() == [None, None, None]
        assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) is None

    await assert_unprojected()
    expected = await rebuild_messenger_contacts()
    assert expected.contacts_synced == 2 and expected.journal_rows_linked == 3 and expected.tasks_linked == 1
    old_ids, previous = await snapshot()
    await db.execute(delete(MemoryItem).where(MemoryItem.id.in_(old_ids)))
    await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_first_contact_write "
                          "CHECK (label <> 'Synthetic first-contact Task' OR contact_memory_item_id IS NULL)"))
    await db.commit()
    await assert_unprojected()

    fallback = AsyncMock(side_effect=AssertionError("Disjoint witnessed histories must finish natively"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514"):
        await entry.handler(db)
    await assert_unprojected()
    await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_first_contact_write"))
    # The newer beta contact is provisionally created before alpha. A
    # first-creation failure for alpha must also roll back beta and its links.
    await db.execute(text("ALTER TABLE public.memory_items ADD CONSTRAINT synthetic_instance_create "
                          "CHECK (metadata->>'user_id' IS DISTINCT FROM 'local-alpha')"))
    await db.commit()
    with pytest.raises(RuntimeError) as failure:
        await entry.handler(db)
    await assert_unprojected()
    assert "create the admitted first instance contact" in str(failure.value)
    assert "SQLSTATE 23514" in str(failure.value)
    await db.execute(text("ALTER TABLE public.memory_items DROP CONSTRAINT synthetic_instance_create"))
    await db.commit()
    assert await dbadmin._native_contact_replay() == expected
    actual, projections = await snapshot()
    assert projections == previous
    await entry.handler(db)
    assert await snapshot() == (actual, projections)
    fallback.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("first,second,channel", [
    ("one_bot", "onebot", "one_bot"), ("messenger.talk", "Nextcloud-Talk", "nextcloud_talk"),
])
async def test_disjoint_routes_replay_historical_messages_without_actor_foreign_keys(
    dbadmin_db: AsyncSession, first: str, second: str, channel: str,
) -> None:
    _handler(proven=True)
    db = dbadmin_db
    owner = await _owner(db)
    unrelated = await _owner(db, "-non-owner")
    first_route = await _route(db, owner, first)
    second_route = await _route(db, owner, second)
    # One address has a directory entry without a Galaris account. The
    # other is known only through its route and the raw inbound journal.
    db.add(MessengerUser(service_id=first_route.service_id, external_id="legacy-alpha"))
    old = await _message(db, first_route, "legacy-actorless", user="legacy-alpha",
                         name="Ancien contact", platform=channel)
    recent = await _message(db, second_route, "legacy-routeless-service", age=1, user="legacy-beta",
                            name="Second contact", platform=channel)
    recent.service_id = None
    await db.commit()

    async def publication() -> tuple[list[UUID], list[object]]:
        ids = []
        state = []
        for event, raw in ((old, "legacy-alpha"), (recent, "legacy-beta")):
            item_id = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == event.id))
            assert item_id is not None
            item = await db.get(MemoryItem, item_id, populate_existing=True)
            assert item is not None and item.owner_agent_id == owner.id and item.owner_user_id is None
            assert (await assert_item_access(item, owner.id)).can_read
            with pytest.raises(MemoryPermissionError):
                await assert_item_access(item, unrelated.id)
            contact = await get_messenger_contact(item_id)
            assert contact is not None
            assert [(alias.namespace, alias.external_id) for alias in contact.identities] == [(channel, raw)]
            assert item.metadata_["user_id"] == raw
            ids.append(item_id)
            state.append((item.title, item.memory_content_hash, item.memory_revision, item.metadata_))
        assert ids[0] != ids[1]
        return ids, state

    historical = await rebuild_messenger_contacts()
    assert historical.contacts_synced == historical.journal_rows_linked == 2
    old_ids, expected = await publication()
    await db.execute(delete(MemoryItem).where(MemoryItem.id.in_(old_ids)))
    await db.commit()
    assert await dbadmin._native_contact_replay() == historical
    current_ids, current = await publication()
    assert current == expected

    versions = text("SELECT id,xmin::text FROM public.memory_items WHERE owner_agent_id=:owner ORDER BY id")
    before = (await db.execute(versions, {"owner": owner.id})).all()
    assert await dbadmin._native_contact_replay() == historical
    assert await publication() == (current_ids, expected)
    assert (await db.execute(versions, {"owner": owner.id})).all() == before


@pytest.mark.asyncio
async def test_sparse_history_keeps_newest_connection_for_the_same_local_service(dbadmin_db: AsyncSession) -> None:
    _handler(proven=True)
    db = dbadmin_db
    owner = await _owner(db)
    first = await _route(db, owner, "one_bot")
    await _route(db, owner, "onebot")  # The same protocol, but a separate identity namespace.
    replacement = Connection(agent_id=owner.id, service_id=first.service_id, active=False, singleton_key=None)
    db.add(replacement)
    await db.flush()
    old = await _message(db, first, "pre-reprovision", user="legacy-address", name="Original", platform="one_bot")
    newest = await _message(db, replacement, "post-reprovision", user="legacy-address", name="Latest", age=1, platform="one_bot")
    newest.service_id = None
    await db.commit()

    reference = await rebuild_messenger_contacts()
    assert reference.rows_scanned == 2 and reference.contacts_synced == reference.journal_rows_linked == 1
    item_id = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == newest.id))
    assert item_id is not None
    item = await db.get(MemoryItem, item_id)
    assert item is not None and item.owner_agent_id == owner.id and item.metadata_["display_name"] == "Latest"
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == old.id)) is None
    await db.execute(delete(MemoryItem).where(MemoryItem.id == item_id))
    await db.commit()

    assert await dbadmin._native_contact_replay() == reference
    linked = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == newest.id))
    item = await db.get(MemoryItem, linked) if linked is not None else None
    assert item is not None and item.owner_agent_id == owner.id and item.metadata_["display_name"] == "Latest"
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == old.id)) is None
    versions = text("SELECT id,xmin::text FROM public.messenger_messages WHERE id IN (:old,:new) ORDER BY id")
    routes = {"old": old.id, "new": newest.id}
    frozen = (await db.execute(versions, routes)).all()
    assert await dbadmin._native_contact_replay() == reference
    assert (await db.execute(versions, routes)).all() == frozen


@pytest.mark.asyncio
@pytest.mark.parametrize("shadow", ["peer-identity", "retired-peer-journal", "retired-local-journal", "unwitnessed-account-alias"])
async def test_first_instance_contact_does_not_acquire_an_unproved_address(
    dbadmin_db: AsyncSession, shadow: str,
) -> None:
    _handler(proven=True)
    db = dbadmin_db
    owner, scopes = await _instance_history(db, "one_bot", "onebot", "one_bot")
    primary, sender, history = scopes[0]
    peer, _, other = scopes[1]
    if shadow == "peer-identity":
        # A registered raw address alone is not opposing inbound evidence.
        db.add(MessengerUser(service_id=peer.service_id, external_id=sender.external_id))
    elif shadow == "unwitnessed-account-alias":
        human = UserModel(email="synthetic-shared-alias@example.org", hashed_password="synthetic", is_active=True)
        db.add(human)
        await db.flush()
        sender.galaris_user_id = scopes[1][1].galaris_user_id = human.id
        other.messenger_user_id = other.sender_messenger_user_id = None
    else:
        same = shadow == "retired-local-journal"
        retired = await _message(db, primary if same else peer, "retired-duplicate", user=sender.external_id,
                                 sender=sender if same else None, platform="one_bot")
        retired.deleted_at = datetime(2021, 1, 1, tzinfo=timezone.utc)
    await db.commit()

    assert await dbadmin._native_contact_replay() is None
    assert await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)) is None
    for row in (history, other):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == row.id)) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("first,second,channel", [
    ("one_bot", "onebot", "one_bot"), ("messenger.talk", "Nextcloud-Talk", "nextcloud_talk"),
])
async def test_distinct_instance_addresses_for_one_witnessed_account_replay_as_aliases(
    dbadmin_db: AsyncSession, first: str, second: str, channel: str,
) -> None:
    _handler(proven=True)
    db = dbadmin_db
    owner, scopes = await _instance_history(db, first, second, channel)
    outsider = await _owner(db, "-outsider")
    human = UserModel(email="synthetic-witnessed-alias@example.org", hashed_password="synthetic", is_active=True)
    db.add(human)
    await db.flush()
    (_, older, old_message), (_, newer, new_message) = scopes
    older.galaris_user_id = newer.galaris_user_id = human.id
    new_message.created_at = datetime(2021, 1, 1, tzinfo=timezone.utc)
    await db.commit()

    async def publication() -> tuple[UUID, tuple[object, ...]]:
        item = (await db.scalars(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id)
                                 .execution_options(populate_existing=True))).one()
        assert item.owner_user_id is None and (await assert_item_access(item, owner.id)).can_read
        with pytest.raises(MemoryPermissionError):
            await assert_item_access(item, outsider.id)
        assert item.metadata_["user_id"] == newer.external_id
        for message in (old_message, new_message):
            assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == message.id)) == item.id
        contact = await get_messenger_contact(item.id)
        assert contact is not None
        roster = {(a.namespace, a.external_id, a.display_name) for a in contact.identities}
        assert roster == {(channel, older.external_id, f"Former {older.external_id}"),
                          (channel, newer.external_id, f"Former {newer.external_id}"),
                          ("galaris", str(human.id), f"Former {older.external_id}")}
        return item.id, (item.memory_content, item.memory_content_hash, item.memory_revision, roster)

    historical = await rebuild_messenger_contacts()
    assert historical.contacts_synced == historical.journal_rows_linked == 2
    original_id, expected = await publication()
    await db.execute(delete(MemoryItem).where(MemoryItem.id == original_id))
    await db.commit()
    assert await dbadmin._native_contact_replay() == historical
    native_id, actual = await publication()
    assert actual == expected

    versions = text("SELECT id, xmin::text FROM public.memory_contact_identities WHERE contact_item_id=:item ORDER BY id")
    before = (await db.execute(versions, {"item": native_id})).all()
    assert await dbadmin._native_contact_replay() == historical
    assert await publication() == (native_id, actual)
    assert (await db.execute(versions, {"item": native_id})).all() == before


@pytest.mark.asyncio
@pytest.mark.parametrize("previous", ["pinned", "unlinked", "contradictory"])
async def test_sparse_instance_alias_history_is_only_preserved_with_its_existing_proof(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, previous: str,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes = await _instance_history(db, "one_bot", "onebot", "one_bot")
    outsider = await _owner(db, "-outsider")
    human = UserModel(email="synthetic-sparse-sender@example.org", hashed_password="synthetic", is_active=True)
    db.add(human)
    await db.flush()
    (route, alias, sparse), (_, origin, anchored) = scopes
    alias.galaris_user_id = origin.galaris_user_id = human.id
    anchored.created_at = datetime(2021, 1, 1, tzinfo=timezone.utc)
    await db.commit()
    # Build true legacy provenance and a durable roster before thinning the
    # journal entry. The primary projection is the other Service's address.
    assert (await rebuild_messenger_contacts()).contacts_synced == 2
    target = await db.scalar(select(Message.contact_memory_item_id).where(Message.id == anchored.id))
    assert target is not None
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == sparse.id)) == target
    pointed: UUID | None = target
    additional: UUID | None = None
    if previous == "unlinked":
        pointed = None
    elif previous == "contradictory":
        unrelated = await create_mail_contact(owner_agent_id=owner.id, display_name="Synthetic unrelated contact",
                                              email="unrelated-sparse-fixture@example.org")
        additional = unrelated.memory_item_id
        pointed = additional
    await db.execute(update(Message).where(Message.id == sparse.id).values(
        messenger_user_id=None, sender_messenger_user_id=None, contact_memory_item_id=pointed,
    ))
    room = Room(connection_id=route.id, external_id="sparse-resumed-room", label="Resumed exact history", conversation_type="text")
    db.add(room)
    await db.flush()
    latest = await _message(db, route, "resumed-exact-witness", user=alias.external_id, sender=alias, room=room,
                            age=2, name="Réapparition de l’alias", platform="one_bot")
    round_ = ConversationRound(room_id=room.id, status="COMPLETED")
    task = Task(label="Synthetic sparse alias Task", agent_id=owner.id, paused=True)
    db.add_all([round_, task])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_.id, message_id=latest.id, role="input", sequence=1),
        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="sparse-alias-observation"),
    ])
    await db.commit()

    async def unchanged_sparse() -> tuple[object, ...]:
        return tuple((await db.execute(text("SELECT xmin::text, service_id, connection_id, user_id, "
            "messenger_user_id, sender_messenger_user_id, contact_memory_item_id FROM public.messenger_messages "
            "WHERE id=:id"), {"id": sparse.id})).one())

    async def provenance() -> _PinnedProvenance:
        source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == target)
                                   .execution_options(populate_existing=True))).one()
        return source.id, source.source_ref, source.excerpt, source.content_hash, dict(source.metadata_)

    async def roster() -> dict[tuple[str, str], tuple[UUID, str]]:
        record = await get_messenger_contact(target)
        assert record is not None and record.owner_agent_id == owner.id
        return {(identity.namespace, identity.external_id): (identity.id, identity.display_name)
                for identity in record.identities}

    historical_row = await unchanged_sparse()
    historical_source = await provenance()
    historical_roster = await roster()
    expected_items = {target} if additional is None else {target, additional}

    async def check_links(expected: UUID | None) -> None:
        assert await unchanged_sparse() == historical_row
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == anchored.id)) == target
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == latest.id)) == expected
        assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == expected
        assert set(await db.scalars(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id))) == expected_items

    fallback = AsyncMock(side_effect=AssertionError("Proven sparse alias replay must not delegate"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    if previous == "unlinked":
        assert await dbadmin._native_contact_replay() is None
    elif previous == "contradictory":
        with pytest.raises(RuntimeError, match="found distinct historical contacts for one account") as failure:
            await entry.handler(db)
        assert alias.external_id not in str(failure.value)
    else:
        await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_sparse_alias_final_write "
                              "CHECK (label <> 'Synthetic sparse alias Task' OR contact_memory_item_id IS NULL)"))
        await db.commit()
        with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514"):
            await entry.handler(db)
        await check_links(None)
        assert await provenance() == historical_source and await roster() == historical_roster
        await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_sparse_alias_final_write"))
        await db.commit()
        await entry.handler(db)
        await check_links(target)
        item = await db.get(MemoryItem, target, populate_existing=True)
        assert item is not None and item.owner_agent_id == owner.id and item.owner_user_id is None
        assert (await assert_item_access(item, owner.id)).can_read
        with pytest.raises(MemoryPermissionError):
            await assert_item_access(item, outsider.id)
        assert item.metadata_["user_id"] == origin.external_id and item.memory_revision == 1
        actual_roster = await roster()
        assert {key: value[0] for key, value in actual_roster.items()} == {key: value[0] for key, value in historical_roster.items()}
        assert actual_roster["one_bot", alias.external_id][1] == "Réapparition de l’alias"
        assert await provenance() == historical_source
        steady = await dbadmin._native_contact_replay()
        assert steady is not None and steady.contacts_synced == 2 and steady.journal_rows_linked == 3
        assert await rebuild_messenger_contacts() == steady
        # Python only echoes the display filename generated on the item.
        sid, ref, excerpt, digest, metadata = historical_source
        assert await provenance() == (sid, ref, excerpt, digest, {**metadata, "memory_filename": item.filename})
        assert await roster() == actual_roster
        await check_links(target)
    if previous != "pinned":
        await check_links(None)
        assert await provenance() == historical_source and await roster() == historical_roster
    fallback.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("first,second,channel,mixed_mail,linked_humans", [
    pytest.param("one_bot", "onebot", "one_bot", False, False, id="onebot"),
    pytest.param("messenger.talk", "Nextcloud-Talk", "nextcloud_talk", False, False, id="nextcloud"),
    pytest.param("one_bot", "onebot", "one_bot", True, False, id="onebot-and-unicode-mail"),
    pytest.param("one_bot", "onebot", "one_bot", False, True, id="onebot-pinned-humans"),
    pytest.param("messenger.talk", "Nextcloud-Talk", "nextcloud_talk", False, True, id="nextcloud-pinned-humans"),
])
async def test_two_proven_instances_keep_distinct_legacy_contacts_after_late_rollback(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, first: str, second: str, channel: str,
    mixed_mail: bool, linked_humans: bool,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes, pinned = await _instance_evidence(db, first, second, channel, linked_humans=linked_humans)
    outsider = await _owner(db, "-outsider") if linked_humans else None
    renamed = "Renommé Élodie Σς Straße" if linked_humans and channel == "nextcloud_talk" else "Renamed"
    latest: list[Message] = []
    rooms: list[Room] = []
    for route, identity, _ in scopes:
        room = Room(connection_id=route.id, label="Separate instance", external_id="room", conversation_type="text")
        db.add(room)
        await db.flush()
        rooms.append(room)
        latest.append(await _message(db, route, f"latest-{identity.external_id}",
                                     name=f"{renamed} {identity.external_id}", age=1, room=room,
                                     user=identity.external_id, sender=identity, platform=channel))
    mail: Message | None = None
    raw_mail = '"Synthetic Mail" <Cafe\u0301@xn--bcher-kva.example.org>'
    if mixed_mail:
        # This history is newer than both OneBot observations. If it is
        # admitted, the late Task failure must also undo its new projection.
        mail_route = await _route(db, owner, "mail")
        mail = await _message(db, mail_route, "unicode-mail", user=raw_mail, age=2, platform="mail")
    round_ = ConversationRound(room_id=rooms[1].id, status="COMPLETED")
    task = Task(label="Synthetic shared-label final Task", agent_id=owner.id, paused=True)
    db.add_all([round_, task])
    await db.flush()
    db.add_all([
        ConversationRoundMessage(round_id=round_.id, message_id=latest[1].id, role="input", sequence=1),
        ConversationTaskLink(round_id=round_.id, task_id=task.id, action_key="late-instance-projection"),
    ])
    await db.execute(text("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_instance_final_write "
                          "CHECK (label <> 'Synthetic shared-label final Task' OR contact_memory_item_id IS NULL)"))
    await db.commit()

    async def links(messages: list[Message]) -> list[UUID | None]:
        return [await db.scalar(select(Message.contact_memory_item_id).where(Message.id == message.id)) for message in messages]

    async def revisions() -> list[int | None]:
        return [await db.scalar(select(MemoryItem.memory_revision).where(MemoryItem.id == item_id)) for item_id in pinned]

    async def owner_items() -> set[UUID]:
        return set(await db.scalars(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id)))

    async def pinned_identities() -> list[tuple[tuple[UUID, str, str, int | None], ...]]:
        snapshots: list[tuple[tuple[UUID, str, str, int | None], ...]] = []
        for (_, identity, _), item_id in zip(scopes, pinned, strict=True):
            record = await get_messenger_contact(item_id)
            assert record is not None and record.owner_agent_id == owner.id
            assert identity.galaris_user_id is not None
            assert {(alias.namespace, alias.external_id, alias.galaris_user_id) for alias in record.identities} == {
                (channel, identity.external_id, None), ("galaris", str(identity.galaris_user_id), identity.galaris_user_id),
            }
            snapshots.append(tuple(sorted((alias.id, alias.namespace, alias.external_id, alias.galaris_user_id)
                                          for alias in record.identities)))
        return snapshots

    async def pinned_provenance() -> list[_PinnedProvenance]:
        snapshots: list[_PinnedProvenance] = []
        for item_id in pinned:
            source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item_id)
                                       .execution_options(populate_existing=True))).one()
            snapshots.append((source.id, source.source_ref, source.excerpt, source.content_hash, dict(source.metadata_)))
        return snapshots

    legacy = AsyncMock(side_effect=AssertionError("Admitted contact history must finish natively"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    prior = [historical for _, _, historical in scopes]
    assert await links(prior) == pinned
    assert await owner_items() == set(pinned)
    before = await revisions()
    aliases = await pinned_identities() if linked_humans else None
    previous_provenance = await pinned_provenance() if linked_humans else None
    with pytest.raises(RuntimeError, match="link Messenger contacts to their conversation tasks.*SQLSTATE 23514"):
        await entry.handler(db)
    assert await links(prior) == pinned and await links(latest) == [None, None]
    assert await revisions() == before
    assert await owner_items() == set(pinned)
    assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) is None
    if aliases is not None:
        assert await pinned_identities() == aliases
        assert await pinned_provenance() == previous_provenance
    if mail is not None:
        assert await links([mail]) == [None]
    await db.execute(text("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_instance_final_write"))
    await db.commit()
    await entry.handler(db)

    assert await links(prior) == await links(latest) == pinned
    assert await db.scalar(select(Task.contact_memory_item_id).where(Task.id == task.id)) == pinned[1]
    assert await revisions() == [2, 2]
    for (_, identity, _), item_id in zip(scopes, pinned, strict=True):
        source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item_id))).one()
        assert source.metadata_["user_id"] == identity.external_id
        assert source.metadata_["messaging_id"] == channel
        assert source.metadata_["display_name"] == f"{renamed} {identity.external_id}"
        item = await db.get(MemoryItem, item_id)
        assert item is not None and (await assert_item_access(item, owner.id)).can_read
        if linked_humans:
            assert source.metadata_["galaris_user_id"] == item.metadata_["galaris_user_id"] == identity.galaris_user_id
            assert item.owner_agent_id == owner.id and item.owner_user_id is None
            assert outsider is not None
            with pytest.raises(MemoryPermissionError):
                await assert_item_access(item, outsider.id)

    async def mail_projection() -> tuple[UUID, UUID, int, str]:
        assert mail is not None
        raw, item_id = (await db.execute(select(Message.user_id, Message.contact_memory_item_id)
                                        .where(Message.id == mail.id))).one()
        assert raw == raw_mail and item_id is not None and item_id not in pinned
        assert await owner_items() == {*pinned, item_id}
        item = await db.get(MemoryItem, item_id, populate_existing=True)
        assert item is not None and item.owner_agent_id == owner.id and item.owner_user_id is None
        assert (await assert_item_access(item, owner.id)).can_read
        source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item_id)
                                   .execution_options(populate_existing=True))).one()
        assert source.source_kind == "messenger_contact"
        assert source.source_ref == item.managed_source_ref and source.content_hash == item.memory_content_hash
        assert source.metadata_["messaging_id"] == "mail"
        assert source.metadata_["user_id"] == item.metadata_["user_id"] == "café@bücher.example.org"
        return item_id, source.id, item.memory_revision, source.source_ref

    mail_before = await mail_projection() if mail is not None else None
    native_provenance = await pinned_provenance() if aliases is not None else None
    await entry.handler(db)
    assert await revisions() == [2, 2]
    assert await links(latest) == pinned
    if mail_before is not None:
        assert mail_before[2] == 1
        assert await mail_projection() == mail_before
    if aliases is not None:
        assert await pinned_identities() == aliases
        assert native_provenance is not None and previous_provenance is not None
        assert await pinned_provenance() == native_provenance
        assert [row[:2] for row in native_provenance] == [row[:2] for row in previous_provenance]
        reference = await rebuild_messenger_contacts()
        assert reference.contacts_synced == 2 and reference.journal_rows_linked == 4 and not reference.failures
        # Python feeds the item snapshot metadata back into provenance on
        # replay, copying its generated filename once. Rust leaves historical
        # absence unchanged, but must preserve a filename Python has stored.
        legacy_provenance: list[_PinnedProvenance] = []
        for item_id, (source_id, ref, excerpt, digest, metadata) in zip(pinned, native_provenance, strict=True):
            item = await db.get(MemoryItem, item_id, populate_existing=True)
            assert item is not None and item.filename == f"messenger-contact-{ref}.json"
            assert "memory_filename" not in metadata
            legacy_provenance.append((source_id, ref, excerpt, digest, {**metadata, "memory_filename": item.filename}))
        assert await pinned_provenance() == legacy_provenance
        assert await rebuild_messenger_contacts() == reference
        assert await pinned_provenance() == legacy_provenance
        assert await dbadmin._native_contact_replay() == reference
        assert await pinned_provenance() == legacy_provenance
        assert await revisions() == [2, 2] and await pinned_identities() == aliases
    legacy.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("problem", ["opposite-pinned-user", "missing-galaris-roster", "inactive-galaris-user"])
async def test_pinned_instance_does_not_invent_or_transfer_a_galaris_identity(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, problem: str,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes, pinned = await _instance_evidence(db, "one_bot", "onebot", "one_bot", linked_humans=True)
    route, identity, _ = scopes[0]
    linked_user = identity.galaris_user_id
    assert linked_user is not None
    latest = await _message(db, route, "new-after-association-change", user=identity.external_id,
                            sender=identity, platform="one_bot", age=2, name="Must not publish")
    if problem == "opposite-pinned-user":
        identity.galaris_user_id = scopes[1][1].galaris_user_id
    elif problem == "missing-galaris-roster":
        await db.execute(text("DELETE FROM public.memory_contact_identities WHERE owner_agent_id=:owner "
                              "AND identity_kind='galaris_user' AND galaris_user_id=:user"),
                         {"owner": owner.id, "user": linked_user})
    else:
        await db.execute(update(UserModel).where(UserModel.id == linked_user).values(is_active=False))
    await db.commit()

    fallback = AsyncMock(side_effect=AssertionError("A proven conflicting identity may not fall back"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", fallback)
    if problem == "opposite-pinned-user":
        # Either the account-wide proof or the exact pinned route can expose
        # the contradiction. The associations must survive both refusals.
        with pytest.raises(RuntimeError, match="conflicting pinned Galaris identity|distinct historical contacts for one account") as failure:
            await entry.handler(db)
        assert identity.external_id not in str(failure.value)
    else:
        assert await dbadmin._native_contact_replay() is None
    fallback.assert_not_awaited()
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == latest.id)) is None
    for (_, _, row), item_id in zip(scopes, pinned, strict=True):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == row.id)) == item_id
        assert await db.scalar(select(MemoryItem.memory_revision).where(MemoryItem.id == item_id)) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("collision", ["opposite-pinned-history", "same-address-different-service"])
async def test_proven_contradiction_never_retargets_legacy_history_or_falls_back(
    dbadmin_db: AsyncSession, monkeypatch: pytest.MonkeyPatch, collision: str,
) -> None:
    entry = _handler(proven=True)
    db = dbadmin_db
    owner, scopes, pinned = await _instance_evidence(db, "one_bot", "onebot", "one_bot")
    a, identity_a, history_a = scopes[0]
    b, _, history_b = scopes[1]
    latest = await _message(db, b, "attempted-latest-B", user="local-beta", sender=scopes[1][1],
                            name="Should not change", age=2, platform="one_bot")
    expected_a = pinned[0]
    if collision == "opposite-pinned-history":
        # A previous buggy association pointed the otherwise exact sender at
        # the other Service's private projection. Do not repair by guessing.
        expected_a = pinned[1]
        await db.execute(update(Message).where(Message.id == history_a.id).values(contact_memory_item_id=expected_a))
        diagnostic = "found conflicting historical instance contact bindings"
    else:
        competitor = MessengerUser(service_id=b.service_id, external_id=identity_a.external_id)
        db.add(competitor)
        await db.flush()
        await _message(db, b, "distinct-origin-same-address", user=competitor.external_id, sender=competitor, platform="one_bot")
        diagnostic = "found competing proven instance identities"

    # This unsupported row sorts first. It must not hide a proven conflict
    # in the remainder of preflight and accidentally trigger Python replay.
    mail = await _route(db, owner, "mail")
    malformed = await db.get(ServiceModel, mail.service_id)
    assert malformed is not None
    malformed.messenger_config = {"service": "mail", "param_map": []}
    unsupported = await _message(db, mail, "uncertain-mapping", user="Synthetic <fixture@example.org>", age=3, platform="mail")
    await db.commit()
    legacy = AsyncMock(side_effect=AssertionError("Explicit ambiguity may not fall back"))
    monkeypatch.setattr(dbadmin, "_reconcile_contacts", legacy)
    with pytest.raises(RuntimeError, match=diagnostic) as failure:
        await entry.handler(db)
    assert identity_a.external_id not in str(failure.value)
    assert await db.scalar(select(Connection.service_id).where(Connection.id == a.id)) == a.service_id
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == history_a.id)) == expected_a
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == history_b.id)) == pinned[1]
    for message in (latest, unsupported):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == message.id)) is None
    assert (await db.scalars(select(MemoryItem.memory_revision).where(MemoryItem.owner_agent_id == owner.id))).all() == [1, 1]
    legacy.assert_not_awaited()


@pytest.mark.asyncio
async def test_mail_replay_reuses_transferred_private_alias_without_rewriting_manual_provenance(
    dbadmin_db: AsyncSession,
) -> None:
    entry = _handler(extended=True)
    db = dbadmin_db
    owner = await _owner(db)
    mail = await _route(db, owner, "mail")
    target = await create_mail_contact(owner_agent_id=owner.id, display_name="Équipe de référence", email="main@example.org")
    retired = await create_mail_contact(owner_agent_id=owner.id, display_name="Ancienne adresse", email="alias@example.org")

    async def rewire_no_existing_evidence(_source: UUID, _target: UUID) -> dict[str, int]:
        return {}

    merged, _counts = await merge_messenger_contacts(
        source_contact_item_id=retired.memory_item_id, target_contact_item_id=target.memory_item_id,
        rewire_references=rewire_no_existing_evidence,
    )
    item = await db.get(MemoryItem, merged.memory_item_id)
    assert item is not None
    prior = dict(item.metadata_), item.managed_source_ref, item.memory_revision
    # Both raw address spellings describe one canonical mailbox. Preserve the
    # historic choice of the newest scope without conflating raw journal rows.
    old = await _message(db, mail, "old-case", name="Old remote name", user="alias@example.org", platform="mail")
    current = await _message(db, mail, "new-case", name="Remote rename", age=1, user="Alias@Example.ORG", platform="mail")
    await db.commit()

    await entry.handler(db)
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == old.id)) is None
    assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == current.id)) == target.memory_item_id
    await db.refresh(item)
    assert (item.metadata_, item.managed_source_ref, item.memory_revision) == prior
    retained = await get_messenger_contact(target.memory_item_id)
    assert retained is not None and retained.identities == merged.identities
    assert await get_messenger_contact(retired.memory_item_id) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("channel,external_id,mail_first", [
    ("matrix", "@person:example.test", True), ("telegram", "4294967337", True),
    ("one_bot", "Synthetic-OneBot-Person", True), ("nextcloud_talk", "Synthetic-Talk-Person", True),
    ("one_bot", "Synthetic-OneBot-Person", False), ("nextcloud_talk", "Synthetic-Talk-Person", False),
])
async def test_mail_and_proven_messenger_sender_share_one_private_roster(
    dbadmin_db: AsyncSession, channel: str, external_id: str, mail_first: bool,
) -> None:
    other_instances = {"one_bot": "onebot", "nextcloud_talk": "messenger.talk"}
    _handler(extended=True, telegram=channel == "telegram", proven=channel in other_instances)
    db = dbadmin_db
    owner = await _owner(db)
    mail = await _route(db, owner, "mail")
    second_route = await _route(db, owner, channel)
    if extra := other_instances.get(channel):
        await _route(db, owner, extra, canonical_param="login" if channel == "nextcloud_talk" else "user_id")
    human = UserModel(email="replay-person@example.org", hashed_password="synthetic", is_active=True)
    db.add(human)
    await db.flush()
    mail_sender = MessengerUser(service_id=mail.service_id, external_id="Person@Example.org", galaris_user_id=human.id)
    other_sender = MessengerUser(service_id=second_route.service_id, external_id=external_id, galaris_user_id=human.id)
    db.add_all([mail_sender, other_sender])
    await db.flush()
    other_name, mail_name = "Référence du second canal", "Référence Mail"
    other_message = await _message(db, second_route, "observed-other", sender=other_sender, user=external_id,
                                   age=int(not mail_first), name=other_name, platform=channel)
    mail_message = await _message(db, mail, "observed-mail", sender=mail_sender, user=mail_sender.external_id,
                                  age=int(mail_first), name=mail_name, platform="mail")
    await db.commit()

    historical = await rebuild_messenger_contacts()
    assert historical.contacts_synced == historical.journal_rows_linked == 2
    expected_item = await db.scalar(select(MemoryItem.id).where(MemoryItem.owner_agent_id == owner.id))
    assert expected_item is not None
    await db.execute(delete(MemoryItem).where(MemoryItem.id == expected_item))
    await db.commit()
    assert await dbadmin._native_contact_replay() == historical
    item = (await db.scalars(select(MemoryItem).where(MemoryItem.owner_agent_id == owner.id))).one()
    source_name, source_channel, source_address = (mail_name, "mail", "person@example.org") if mail_first else (
        other_name, channel, external_id)
    assert item.metadata_["display_name"] == source_name
    assert item.metadata_["messaging_id"] == source_channel
    source = (await db.scalars(select(MemorySource).where(MemorySource.item_id == item.id))).one()
    assert source.metadata_["messaging_id"] == source_channel
    assert source.metadata_["user_id"] == source_address
    for msg in (other_message, mail_message):
        assert await db.scalar(select(Message.contact_memory_item_id).where(Message.id == msg.id)) == item.id
    record = await get_messenger_contact(item.id)
    assert record is not None
    assert {(identity.namespace, identity.external_id) for identity in record.identities} == {
        ("mail", "person@example.org"), (channel, external_id), ("galaris", str(human.id)),
    }
    alias_query = text("SELECT display_name, xmin::text FROM public.memory_contact_identities "
                       "WHERE contact_item_id=:item AND identity_kind='galaris_user'")
    alias_before = (await db.execute(alias_query, {"item": item.id})).one()
    # Historical newest-first replay uses the newest source body, but the
    # last eligible (older) observation supplies the shared alias name.
    assert alias_before.display_name == (other_name if mail_first else mail_name)
    assert await dbadmin._native_contact_replay() is not None
    assert (await db.execute(alias_query, {"item": item.id})).one() == alias_before
