from __future__ import annotations

import json

import pytest
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession

from app.chat.dbadmin import register_dbadmin as register_chat_dbadmin
from core.authorize import Privilege, PrivilegeList, Role, RolePrivilege
from core.authorize.dbadmin import register_dbadmin as register_authorize_dbadmin
from core.dbadmin import (
    DbAdminAction,
    DbAdminActionStatus,
    DbAdminFatalError,
    DbAdminNativeAction,
    DbAdminPhase,
    DbAdminRegistry,
    SchemaTransitionSet,
)
from core.dbadmin.actions import run_actions, run_datasets, stage_actions, validate_open_actions
from core.dbadmin.models import DbAdminActionRecord
from core.params import Param, Params


_ENABLE_ACTION = "app.chat.enable_native_channel_by_default"
_ORIGINAL_CHECKSUM = "enable-internal-when-native-chat-is-introduced"
_INTRODUCE_CHAT = SchemaTransitionSet(added_tables=frozenset({"chat_emoji_usages"}))
_UNCHANGED = SchemaTransitionSet()
_GRANT_ACTION = "app.chat.migrate_internal_messenger_privilege_grants"
_GRANT_CHECKSUM = "v1-copy-four-legacy-grants"
_GRANT_PHASE = DbAdminPhase.BEFORE_EXPAND
_NEW_PRIVILEGES = SchemaTransitionSet(added_tables=frozenset({"privileges"}))
_UNREAD_ACTION = "app.chat.baseline_durable_unread_state"


@pytest.mark.parametrize("optional_native", [
    (), (_GRANT_ACTION,), (_UNREAD_ACTION,), (_GRANT_ACTION, _UNREAD_ACTION),
    None,
])
def test_chat_registry_selects_exact_compiled_actions_or_historical_fallback(
    monkeypatch: pytest.MonkeyPatch,
    optional_native: tuple[str, ...] | None,
) -> None:
    # Replace the binary transport boundary while keeping catalogue decoding
    # and declaration registration real for full and partially upgraded images.
    from core.dbadmin._internal import native_action_catalogue

    phase = {
        _ENABLE_ACTION: DbAdminPhase.AFTER_DATASET.value,
        _GRANT_ACTION: _GRANT_PHASE.value,
        _UNREAD_ACTION: DbAdminPhase.AFTER_EXPAND.value,
    }
    keys = () if optional_native is None else (_ENABLE_ACTION, *optional_native)
    entries = [
        {"group": "app.chat", "action": {"key": key, "phase": phase[key], "required": True}}
        for key in keys
    ]

    def binary(command: str) -> bytes:
        assert command == "dbadmin-action-catalogue"
        return json.dumps(entries).encode()

    monkeypatch.setattr(native_action_catalogue, "local_command", binary)
    native_action_catalogue._read_catalogue.cache_clear()
    try:
        registry = DbAdminRegistry()
        if optional_native is None:
            with pytest.raises(DbAdminFatalError, match=_ENABLE_ACTION):
                register_chat_dbadmin(registry)
            return
        register_chat_dbadmin(registry)
        assert {a.key for a in registry.actions if isinstance(a, DbAdminNativeAction)} == set(keys)
        assert {a.key: a.checksum for a in registry.actions if isinstance(a, DbAdminAction)} == {
            key: checksum for key, checksum in (
                (_GRANT_ACTION, _GRANT_CHECKSUM),
                (_UNREAD_ACTION, "v1-backfill-authors-and-baseline-existing-room-history"),
            ) if key not in keys
        }
    finally:
        native_action_catalogue._read_catalogue.cache_clear()


@pytest.mark.asyncio
async def test_dbadmin_enables_native_chat_only_at_introduction_and_preserves_admin_opt_out(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_chat_dbadmin(registry)
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _ENABLE_ACTION))
    digest = "d" * 64
    await db.execute(
        update(Param).where(Param.name == Params.MESSENGER_ENABLED_CHANNELS)
        .values(value='[ "matrix", "telegram", "matrix" ]', default_digest=digest)
    )
    await db.commit()
    unrelated = SchemaTransitionSet(added_tables=frozenset({"messenger_messages"}))
    await stage_actions(registry, unrelated)
    assert await run_actions(registry, DbAdminPhase.AFTER_DATASET, unrelated) == ((), ())
    await stage_actions(registry, _INTRODUCE_CHAT)
    assert await run_actions(registry, DbAdminPhase.AFTER_EXPAND, _INTRODUCE_CHAT) == ((), ())

    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _INTRODUCE_CHAT)
    assert not issues and [(result.key, result.status) for result in results] == [
        (_ENABLE_ACTION, DbAdminActionStatus.APPLIED),
    ]
    assert (await db.execute(
        select(Param.value, Param.default_digest).where(Param.name == Params.MESSENGER_ENABLED_CHANNELS)
    )).one() == ('["internal","matrix","telegram","matrix"]', digest)

    # Already enabled lists keep their exact stored representation and ordering.
    already_enabled = '[ "telegram", "internal", "matrix" ]'
    await _set_channels(db, already_enabled)
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _INTRODUCE_CHAT)
    assert not issues and results[0].status is DbAdminActionStatus.ALREADY_SATISFIED
    assert await _channels(db) == already_enabled

    opted_out = '[ "telegram", "matrix" ]'
    await _set_channels(db, opted_out)
    await stage_actions(registry, _UNCHANGED)
    assert not await run_datasets(registry)
    assert await run_actions(registry, DbAdminPhase.AFTER_DATASET, _UNCHANGED) == ((), ())
    assert await _channels(db) == opted_out


@pytest.mark.asyncio
async def test_dbadmin_resumes_failed_legacy_chat_action_without_schema_delta(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_chat_dbadmin(registry)
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _ENABLE_ACTION))
    db.add(DbAdminActionRecord(
        key=_ENABLE_ACTION, phase=DbAdminPhase.AFTER_DATASET.value,
        checksum=_ORIGINAL_CHECKSUM, status="failed", attempts=1,
        last_error="synthetic prior interruption",
    ))
    invalid = '["matrix", 42]'
    await _set_channels(db, invalid)
    assert not await validate_open_actions(registry)

    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _UNCHANGED)
    assert results[0].status is DbAdminActionStatus.FAILED
    assert len(issues) == 1 and issues[0].fatal
    assert issues[0].message == "MESSENGER_ENABLED_CHANNELS must be a JSON string array"
    assert await _channels(db) == invalid

    await _set_channels(db, '["telegram","matrix"]')
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _UNCHANGED)
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert await _channels(db) == '["internal","telegram","matrix"]'
    assert (await db.execute(
        select(DbAdminActionRecord.checksum, DbAdminActionRecord.status)
        .where(DbAdminActionRecord.key == _ENABLE_ACTION)
    )).one() == (_ORIGINAL_CHECKSUM, "applied")


@pytest.mark.asyncio
async def test_dbadmin_rolls_back_chat_activation_if_its_receipt_cannot_commit(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_chat_dbadmin(registry)
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _ENABLE_ACTION))
    original = '["matrix"]'
    await _set_channels(db, original)
    await stage_actions(registry, _INTRODUCE_CHAT)
    await db.execute(text("""
        ALTER TABLE public.dbadmin_actions ADD CONSTRAINT synthetic_block_chat_receipt
        CHECK (key <> 'app.chat.enable_native_channel_by_default' OR status <> 'applied')
    """))
    await db.commit()

    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _UNCHANGED)
    assert results[0].status is DbAdminActionStatus.FAILED
    assert len(issues) == 1 and issues[0].fatal and "synthetic_block_chat_receipt" in issues[0].message
    assert await _channels(db) == original
    assert await db.scalar(
        select(DbAdminActionRecord.status).where(DbAdminActionRecord.key == _ENABLE_ACTION)
    ) == "deferred"

    await db.execute(text("ALTER TABLE public.dbadmin_actions DROP CONSTRAINT synthetic_block_chat_receipt"))
    await db.commit()
    results, issues = await run_actions(registry, DbAdminPhase.AFTER_DATASET, _UNCHANGED)
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert await _channels(db) == '["internal","matrix"]'


async def _set_channels(db: AsyncSession, value: str) -> None:
    assert await db.scalar(
        update(Param).where(Param.name == Params.MESSENGER_ENABLED_CHANNELS)
        .values(value=value)
        .returning(Param.name)
    ) == Params.MESSENGER_ENABLED_CHANNELS
    await db.commit()


async def _channels(db: AsyncSession) -> str | None:
    return await db.scalar(
        select(Param.value).where(Param.name == Params.MESSENGER_ENABLED_CHANNELS)
    )


@pytest.mark.asyncio
async def test_dbadmin_copies_legacy_chat_grants_when_privileges_already_exist(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_chat_dbadmin(registry)
    legacy_role = Role(code="synthetic_legacy_chat")
    native_role = Role(code="synthetic_native_chat")
    custom_list = PrivilegeList(display_name="Synthetic administrator choice")
    legacy = [
        Privilege(code=f"INTERNAL_MESSENGER_{name}", display_name=f"Old {name}")
        for name in ("ACCESS", "CALL", "MANAGE", "SEND")
    ]
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _GRANT_ACTION))
    await db.execute(delete(Privilege).where(Privilege.code == "CHAT_CALL"))
    db.add_all([legacy_role, native_role, custom_list, *legacy])
    await db.flush()
    access = await db.scalar(select(Privilege).where(Privilege.code == "CHAT_ACCESS"))
    assert access is not None
    access.privilege_list_id = custom_list.id
    db.add_all([
        RolePrivilege(role_id=legacy_role.id, privilege_id=row.id) for row in legacy
    ])
    db.add(RolePrivilege(role_id=native_role.id, privilege_id=access.id))
    await db.commit()
    await stage_actions(registry, _NEW_PRIVILEGES)
    assert await run_actions(registry, _GRANT_PHASE, _NEW_PRIVILEGES) == ((), ())

    before_codes = {row.code for row in legacy}
    assert await _granted_codes(db, legacy_role.id) == before_codes
    await stage_actions(registry, _UNCHANGED)
    results, issues = await run_actions(registry, _GRANT_PHASE, _UNCHANGED)
    assert not issues and [(result.key, result.status) for result in results] == [
        (_GRANT_ACTION, DbAdminActionStatus.APPLIED),
    ]
    chat_codes = {"CHAT_ACCESS", "CHAT_CALL", "CHAT_MANAGE", "CHAT_SEND"}
    assert await _granted_codes(db, legacy_role.id) == before_codes | chat_codes
    assert await _granted_codes(db, native_role.id) == {"CHAT_ACCESS"}
    assert (await db.execute(
        select(Privilege.id, Privilege.privilege_list_id).where(Privilege.code == "CHAT_ACCESS")
    )).one() == (access.id, custom_list.id)
    assert await db.scalar(
        select(Privilege.display_name).where(Privilege.code == "CHAT_CALL")
    ) == "privilege.CHAT_CALL"

    # Once the old declarations are retired, later sync must not regrant a revoke.
    send_id = await db.scalar(select(Privilege.id).where(Privilege.code == "CHAT_SEND"))
    assert send_id is not None
    await db.execute(delete(Privilege).where(Privilege.code.in_(before_codes)))
    await db.execute(delete(RolePrivilege).where(
        RolePrivilege.role_id == legacy_role.id, RolePrivilege.privilege_id == send_id,
    ))
    await db.commit()
    results, issues = await run_actions(registry, _GRANT_PHASE, _UNCHANGED)
    assert not issues and results[0].status is DbAdminActionStatus.ALREADY_SATISFIED
    assert await _granted_codes(db, legacy_role.id) == chat_codes - {"CHAT_SEND"}


@pytest.mark.asyncio
async def test_dbadmin_rejects_an_incompatible_pending_chat_grant_before_resuming_legacy_checksum(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_chat_dbadmin(registry)
    role = Role(code="synthetic_pending_chat")
    privilege = Privilege(code="INTERNAL_MESSENGER_SEND")
    await db.execute(delete(DbAdminActionRecord).where(DbAdminActionRecord.key == _GRANT_ACTION))
    db.add_all([
        role, privilege,
        DbAdminActionRecord(
            key=_GRANT_ACTION, phase=_GRANT_PHASE.value, checksum="wrong-grant-checksum",
            status="failed", attempts=1, last_error="synthetic previous failure",
        ),
    ])
    await db.flush()
    db.add(RolePrivilege(role_id=role.id, privilege_id=privilege.id))
    await db.commit()

    with pytest.raises(DbAdminFatalError, match="changed checksum without declared compatibility"):
        await validate_open_actions(registry)
    results, issues = await run_actions(registry, _GRANT_PHASE, _UNCHANGED)
    assert results[0].status is DbAdminActionStatus.DEFERRED
    assert len(issues) == 1 and issues[0].fatal
    assert await _granted_codes(db, role.id) == {"INTERNAL_MESSENGER_SEND"}

    await db.execute(
        update(DbAdminActionRecord).where(DbAdminActionRecord.key == _GRANT_ACTION)
        .values(checksum=_GRANT_CHECKSUM)
    )
    await db.commit()
    assert not await validate_open_actions(registry)
    # A pending action still resumes even when its normal delta predicate is false.
    results, issues = await run_actions(registry, _GRANT_PHASE, _NEW_PRIVILEGES)
    assert not issues and results[0].status is DbAdminActionStatus.APPLIED
    assert await _granted_codes(db, role.id) == {"INTERNAL_MESSENGER_SEND", "CHAT_SEND"}


async def _granted_codes(db: AsyncSession, role_id: int) -> set[str]:
    return set(await db.scalars(
        select(Privilege.code).join(RolePrivilege, RolePrivilege.privilege_id == Privilege.id)
        .where(RolePrivilege.role_id == role_id)
    ))


@pytest.mark.asyncio
async def test_chat_organization_respects_admin_moves_and_deletion_across_datasets(
    dbadmin_db: AsyncSession,
) -> None:
    db = dbadmin_db
    registry = DbAdminRegistry()
    register_authorize_dbadmin(registry)
    register_chat_dbadmin(registry)
    assert not await run_datasets(registry)

    privilege_list = await db.scalar(
        select(PrivilegeList).where(
            PrivilegeList.display_name == "authorize.privilegeLists.defaults.discussion"
        )
    )
    assert privilege_list is not None
    rows = (
        await db.execute(
            select(Privilege.code, Privilege.privilege_list_id)
            .where(Privilege.code.like("CHAT_%"))
            .order_by(Privilege.code)
        )
    ).all()
    assert [code for code, _list_id in rows] == [
        "CHAT_ACCESS",
        "CHAT_CALL",
        "CHAT_IMPERSONATE",
        "CHAT_MANAGE",
        "CHAT_SEND",
    ]
    assert {list_id for _code, list_id in rows} == {privilege_list.id}

    other_list = PrivilegeList(display_name="Administrator choice")
    db.add(other_list)
    await db.flush()
    privilege = await db.scalar(
        select(Privilege).where(Privilege.code == "CHAT_ACCESS")
    )
    assert privilege is not None
    privilege.privilege_list_id = other_list.id
    await db.commit()

    assert not await run_datasets(registry)
    assert await db.scalar(select(Privilege.privilege_list_id).where(
        Privilege.code == "CHAT_ACCESS",
    )) == other_list.id

    await db.delete(privilege_list)
    await db.commit()
    assert not await run_datasets(registry)
    assert await db.scalar(select(PrivilegeList.id).where(PrivilegeList.display_name.in_((
        "Chat", "authorize.privilegeLists.defaults.discussion",
    )))) is None
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "CHAT_SEND")) is None
    assert await db.scalar(select(Privilege.privilege_list_id).where(Privilege.code == "CHAT_ACCESS")) == other_list.id
