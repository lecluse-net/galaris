"""Contact administration over Memory and canonical conversation references."""

from __future__ import annotations

from uuid import UUID

from sqlalchemy import update

from app.conversation import ConversationRound
from app.memory import (
    MessengerContactRecord,
    MemoryNotFoundError,
    get_messenger_contact,
    lock_messenger_contact,
    create_address_book_contact,
    split_messenger_contact,
    forget_messenger_contact,
    list_messenger_contacts,
    list_messenger_contacts_for_owners,
    merge_messenger_contacts,
    update_messenger_contact,
)
from app.messenger import Message, search_agent_users
from app.work import Work
from core.database import get_db

from .contracts import ReachableHumanContact
from .models import ContactDiscoveryJob
from .countries import apply_country_defaults
from .schemas import (
    ContactIdentityRead,
    ContactForgetResult,
    ContactMergeResult,
    ContactPage,
    ContactRead,
    ContactUpdate,
    ContactCreate,
)


async def _canonical_contact_index(
    owner_agent_id: int,
    *,
    messenger_identities: set[tuple[str, str]],
    galaris_user_ids: set[int],
) -> tuple[
    dict[tuple[str, str], MessengerContactRecord],
    dict[int, MessengerContactRecord],
]:
    """Index the canonical contacts matching reachable strong identities."""

    by_messenger: dict[tuple[str, str], MessengerContactRecord] = {}
    by_galaris_user: dict[int, MessengerContactRecord] = {}
    messenger_keys = sorted(messenger_identities)
    user_ids = sorted(galaris_user_ids)
    # Keep query parameters bounded when several channels return large directories.
    for start in range(0, max(len(messenger_keys), len(user_ids)), 500):
        offset = 0
        while True:
            records, total = await list_messenger_contacts(
                owner_agent_id=owner_agent_id,
                limit=500,
                offset=offset,
                messenger_identities=messenger_keys[start:start + 500],
                galaris_user_ids=user_ids[start:start + 500],
            )
            for record in records:
                for identity in record.identities:
                    if identity.kind == "messenger":
                        by_messenger[(identity.namespace, identity.external_id)] = record
                    elif identity.galaris_user_id is not None:
                        by_galaris_user[identity.galaris_user_id] = record
            if len(records) < 500 or offset + len(records) >= total:
                break
            offset += len(records)
    return by_messenger, by_galaris_user


async def list_reachable_humans(
    *, agent_id: int, query: str = ""
) -> tuple[ReachableHumanContact, ...]:
    """List reachable humans and collapse routes belonging to one canonical contact."""

    identities = [identity for identity in await search_agent_users(agent_id, query, require_internal_room=True)
        if not identity[3].is_ai and identity[3].agent_id is None]
    if not identities:
        return ()
    by_messenger, by_galaris_user = await _canonical_contact_index(
        agent_id,
        messenger_identities={(platform, user.external_id) for _connection, _tool, platform, user in identities},
        galaris_user_ids={user.galaris_user_id for _connection, _tool, _platform, user in identities
            if user.galaris_user_id is not None},
    )
    contacts: dict[tuple[str, object], ReachableHumanContact] = {}
    for connection_id, service_id, platform, user in identities:
        canonical = by_messenger.get((platform, user.external_id))
        if canonical is None and user.galaris_user_id is not None:
            canonical = by_galaris_user.get(user.galaris_user_id)
        if canonical is not None:
            key: tuple[str, object] = ("contact", canonical.memory_item_id)
        elif user.galaris_user_id is not None:
            key = ("galaris_user", user.galaris_user_id)
        else:
            key = ("messenger_user", user.id)
        contacts.setdefault(
            key,
            ReachableHumanContact(
                connection_id=connection_id,
                service_id=service_id,
                platform=platform,
                user_id=user.external_id,
                display_name=(
                    canonical.display_name
                    if canonical is not None
                    else (user.display_name or user.external_id)
                ),
                contact_item_id=(
                    canonical.memory_item_id if canonical is not None else None
                ),
                galaris_user_id=user.galaris_user_id,
            ),
        )
    return tuple(
        sorted(
            contacts.values(),
            key=lambda contact: (
                contact.display_name.casefold(),
                contact.platform,
                contact.connection_id,
                contact.user_id,
            ),
        )
    )


def _read(record: MessengerContactRecord) -> ContactRead:
    return ContactRead(
        memory_item_id=record.memory_item_id,
        owner_agent_id=record.owner_agent_id,
        display_name=record.display_name,
        memory_title=record.title,
        identities=[
            ContactIdentityRead(
                id=identity.id,
                kind=identity.kind,
                namespace=identity.namespace,
                external_id=identity.external_id,
                display_name=identity.display_name,
                galaris_user_id=identity.galaris_user_id,
            )
            for identity in record.identities
        ],
        linked_memory_count=record.linked_memory_count,
        created_at=record.created_at,
        updated_at=record.updated_at,
        coordinates=record.coordinates,
    )


async def list_contacts(
    *, agent_id: int, query: str, limit: int, offset: int
) -> ContactPage:
    records, total = await list_messenger_contacts(
        owner_agent_id=agent_id,
        query=query,
        limit=limit,
        offset=offset,
    )
    return _contact_page(records, total, limit=limit, offset=offset)


async def list_contacts_for_owners(
    *, owner_agent_ids: frozenset[int] | None, query: str, limit: int, offset: int,
) -> ContactPage:
    records, total = await list_messenger_contacts_for_owners(
        owner_agent_ids=owner_agent_ids, query=query, limit=limit, offset=offset,
    )
    return _contact_page(records, total, limit=limit, offset=offset)


def _contact_page(
    records: tuple[MessengerContactRecord, ...], total: int, *, limit: int, offset: int,
) -> ContactPage:
    return ContactPage(
        items=[_read(record) for record in records],
        total=total,
        limit=limit,
        offset=offset,
        has_more=offset + len(records) < total,
    )


async def get_contact(*, agent_id: int, contact_item_id: UUID, for_update: bool = False) -> ContactRead:
    """Read a canonical contact without exposing another agent's private directory."""
    return await get_contact_for_owners(
        contact_item_id=contact_item_id, owner_agent_ids=frozenset({agent_id}), for_update=for_update,
    )


async def get_contact_for_owners(
    *, contact_item_id: UUID, owner_agent_ids: frozenset[int] | None, for_update: bool = False,
) -> ContactRead:
    contact = await (lock_messenger_contact(contact_item_id) if for_update else get_messenger_contact(contact_item_id))
    if contact is None or (owner_agent_ids is not None and contact.owner_agent_id not in owner_agent_ids):
        raise MemoryNotFoundError("Contact not found.")
    return _read(contact)


async def update_contact(*, contact_item_id: UUID, data: ContactUpdate) -> ContactRead:
    coordinates = apply_country_defaults(data.coordinates)
    if data.split_identity_ids:
        return _read(await split_messenger_contact(contact_item_id=contact_item_id,
            identity_ids=tuple(data.split_identity_ids),
            expected_identity_ids=tuple(data.expected_identity_ids or ()), display_name=data.display_name,
            coordinates=coordinates))
    return _read(await update_messenger_contact(
        contact_item_id=contact_item_id, display_name=data.display_name,
        coordinates=coordinates,
    ))


async def create_contact(data: ContactCreate) -> ContactRead:
    return _read(await create_address_book_contact(owner_agent_id=data.agent_id,
        display_name=data.display_name, email=str(data.email) if data.email else None,
        coordinates=apply_country_defaults(data.coordinates)))


def _rowcount(result: object) -> int:
    value = getattr(result, "rowcount", 0)
    return value if isinstance(value, int) else 0


async def _rewire_conversation_references(
    source_contact_item_id: UUID, target_contact_item_id: UUID
) -> dict[str, int]:
    messages = await get_db().execute(
        update(Message)
        .where(Message.contact_memory_item_id == source_contact_item_id)
        .values(contact_memory_item_id=target_contact_item_id)
    )
    rounds = await get_db().execute(
        update(ConversationRound)
        .where(
            ConversationRound.contact_memory_item_id == source_contact_item_id
        )
        .values(contact_memory_item_id=target_contact_item_id)
    )
    work_items = await get_db().execute(
        update(Work)
        .where(Work.contact_memory_item_id == source_contact_item_id)
        .values(contact_memory_item_id=target_contact_item_id)
    )
    await get_db().execute(update(ContactDiscoveryJob).where(
        ContactDiscoveryJob.contact_item_id == source_contact_item_id,
    ).values(contact_item_id=target_contact_item_id))
    from .references import update_contact_references
    return {
        "messages": _rowcount(messages),
        "conversation_rounds": _rowcount(rounds),
        "work_items": _rowcount(work_items),
        **await update_contact_references(source_contact_item_id, target_contact_item_id),
    }


async def _clear_conversation_references(
    contact_item_id: UUID,
) -> dict[str, int]:
    await get_db().execute(update(ContactDiscoveryJob).where(
        ContactDiscoveryJob.contact_item_id == contact_item_id,
    ).values(contact_item_id=None, status="ignored", lease_token=None, lease_expires_at=None))
    messages = await get_db().execute(
        update(Message)
        .where(Message.contact_memory_item_id == contact_item_id)
        .values(contact_memory_item_id=None)
    )
    rounds = await get_db().execute(
        update(ConversationRound)
        .where(ConversationRound.contact_memory_item_id == contact_item_id)
        .values(contact_memory_item_id=None)
    )
    work_items = await get_db().execute(
        update(Work)
        .where(Work.contact_memory_item_id == contact_item_id)
        .values(contact_memory_item_id=None)
    )
    from .references import update_contact_references
    return {
        "messages": _rowcount(messages),
        "conversation_rounds": _rowcount(rounds),
        "work_items": _rowcount(work_items),
        **await update_contact_references(contact_item_id, None),
    }


async def merge_contacts(
    *, source_contact_item_id: UUID, target_contact_item_id: UUID
) -> ContactMergeResult:
    from app.memory import get_messenger_contact
    from .directory import lock_contact_directory

    source = await get_messenger_contact(source_contact_item_id)
    if source is not None:
        await lock_contact_directory(source.owner_agent_id)
    merged, rewired = await merge_messenger_contacts(
        source_contact_item_id=source_contact_item_id,
        target_contact_item_id=target_contact_item_id,
        rewire_references=_rewire_conversation_references,
    )
    return ContactMergeResult(contact=_read(merged), rewired=rewired)


async def forget_contact(*, contact_item_id: UUID) -> ContactForgetResult:
    from app.memory import get_messenger_contact
    from .directory import lock_contact_directory

    current = await get_messenger_contact(contact_item_id)
    if current is not None:
        await lock_contact_directory(current.owner_agent_id)
        from .discovery import cancel_contact_discovery
        await cancel_contact_discovery(contact_item_id)
    cleared = await forget_messenger_contact(
        contact_item_id=contact_item_id,
        clear_references=_clear_conversation_references,
    )
    return ContactForgetResult(
        forgotten_contact_item_id=contact_item_id,
        forgotten_memories=cleared.pop("memories", 0),
        resources_deleted=cleared.pop("resources", 0),
        cleared=cleared,
    )


__all__ = [
    "forget_contact",
    "get_contact",
    "list_contacts",
    "list_reachable_humans",
    "merge_contacts",
    "update_contact",
    "create_contact",
]
