"""Compatibility actions for packaged binaries with a partial Chat catalogue."""

from sqlalchemy import select, text
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.ext.asyncio import AsyncSession

from core.authorize import Privilege, RolePrivilege
from core.dbadmin import DbAdminAction, DbAdminPhase, DbAdminRegistry, SchemaTransitionSet

from . import privileges
from .dbadmin import _GRANT_ACTION, _UNREAD_ACTION


_LEGACY_PRIVILEGE_CODES = {
    "INTERNAL_MESSENGER_ACCESS": "CHAT_ACCESS",
    "INTERNAL_MESSENGER_CALL": "CHAT_CALL",
    "INTERNAL_MESSENGER_MANAGE": "CHAT_MANAGE",
    "INTERNAL_MESSENGER_SEND": "CHAT_SEND",
}
_UNREAD_COLUMNS = frozenset(
    {
        "messenger_messages.journal_position",
        "messenger_messages.sender_messenger_user_id",
        "messenger_messages.counts_as_unread",
        "messenger_room_users.read_through_position",
    }
)


def _introduces_durable_unread_state(transitions: SchemaTransitionSet) -> bool:
    return bool(_UNREAD_COLUMNS.intersection(transitions.added_columns))


async def _baseline_durable_unread_state(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> None:
    """Backfill authors and baseline all pre-existing room history as read."""

    await session.execute(
        text(
            """
            UPDATE messenger_messages AS message
               SET sender_messenger_user_id = sender.id
              FROM messenger_users AS sender
             WHERE message.sender_messenger_user_id IS NULL
               AND message.service_id = sender.service_id
               AND NULLIF(message.metadata ->> 'sender_id', '') = sender.external_id
            """
        )
    )
    await session.execute(
        text(
            """
            UPDATE messenger_room_users AS membership
               SET read_through_position = latest.position
              FROM (
                    SELECT messenger_room_id AS room_id,
                           MAX(journal_position) AS position
                      FROM messenger_messages
                     WHERE messenger_room_id IS NOT NULL
                     GROUP BY messenger_room_id
                   ) AS latest
             WHERE membership.room_id = latest.room_id
               AND (
                    membership.read_through_position IS NULL
                    OR membership.read_through_position < latest.position
               )
            """
        )
    )


async def _durable_unread_state_is_baselined(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> bool:
    pending = await session.scalar(
        text(
            """
            SELECT EXISTS (
                SELECT 1
                  FROM messenger_room_users AS membership
                  JOIN (
                        SELECT messenger_room_id AS room_id,
                               MAX(journal_position) AS position
                          FROM messenger_messages
                         WHERE messenger_room_id IS NOT NULL
                         GROUP BY messenger_room_id
                       ) AS latest ON latest.room_id = membership.room_id
                 WHERE membership.read_through_position IS NULL
                    OR membership.read_through_position < latest.position
            )
            """
        )
    )
    return pending is False


def _privilege_table_already_exists(transitions: SchemaTransitionSet) -> bool:
    return "privileges" not in transitions.added_tables


async def _migrate_legacy_grants(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> None:
    descriptions = {
        "CHAT_ACCESS": privileges.CHAT_ACCESS,
        "CHAT_CALL": privileges.CHAT_CALL,
        "CHAT_MANAGE": privileges.CHAT_MANAGE,
        "CHAT_SEND": privileges.CHAT_SEND,
    }
    for legacy_code, chat_code in _LEGACY_PRIVILEGE_CODES.items():
        chat_id = await session.scalar(
            pg_insert(Privilege)
            .values(code=chat_code, display_name=descriptions[chat_code])
            .on_conflict_do_update(
                index_elements=[Privilege.code],
                set_={"display_name": descriptions[chat_code]},
            )
            .returning(Privilege.id)
        )
        legacy_id = await session.scalar(
            select(Privilege.id).where(Privilege.code == legacy_code)
        )
        if legacy_id is None or chat_id is None:
            continue
        role_ids = tuple(
            (await session.scalars(
                select(RolePrivilege.role_id).where(
                    RolePrivilege.privilege_id == legacy_id
                )
            )).all()
        )
        if role_ids:
            await session.execute(
                pg_insert(RolePrivilege)
                .values(
                    [
                        {"role_id": role_id, "privilege_id": chat_id}
                        for role_id in role_ids
                    ]
                )
                .on_conflict_do_nothing()
            )


async def _legacy_grants_are_migrated(
    session: AsyncSession,
    _transitions: SchemaTransitionSet,
) -> bool:
    for legacy_code, chat_code in _LEGACY_PRIVILEGE_CODES.items():
        legacy_id = await session.scalar(
            select(Privilege.id).where(Privilege.code == legacy_code)
        )
        if legacy_id is None:
            continue
        chat_id = await session.scalar(
            select(Privilege.id).where(Privilege.code == chat_code)
        )
        if chat_id is None:
            return False
        legacy_roles = set(
            (await session.scalars(
                select(RolePrivilege.role_id).where(
                    RolePrivilege.privilege_id == legacy_id
                )
            )).all()
        )
        chat_roles = set(
            (await session.scalars(
                select(RolePrivilege.role_id).where(
                    RolePrivilege.privilege_id == chat_id
                )
            )).all()
        )
        if not legacy_roles <= chat_roles:
            return False
    return True


def register_missing_actions(registry: DbAdminRegistry, compiled: frozenset[str]) -> None:
    if _UNREAD_ACTION not in compiled:
        registry.register_action(DbAdminAction(
            key=_UNREAD_ACTION,
            phase=DbAdminPhase.AFTER_EXPAND,
            checksum="v1-backfill-authors-and-baseline-existing-room-history",
            predicate=_introduces_durable_unread_state,
            handler=_baseline_durable_unread_state,
            postcondition=_durable_unread_state_is_baselined,
        ))
    if _GRANT_ACTION not in compiled:
        registry.register_action(DbAdminAction(
            key=_GRANT_ACTION,
            phase=DbAdminPhase.BEFORE_EXPAND,
            checksum="v1-copy-four-legacy-grants",
            predicate=_privilege_table_already_exists,
            handler=_migrate_legacy_grants,
            postcondition=_legacy_grants_are_migrated,
        ))
