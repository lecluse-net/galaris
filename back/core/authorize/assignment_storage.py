"""Committed assignment removal and its in-transaction compatibility path."""

from pathlib import Path
from typing import Literal, TypedDict

from pydantic import TypeAdapter
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession

from core.database import committed_native_write, get_db, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel, notify_user_access_changed

from .admin_guard import (
    AdministratorConflictError,
    lock_administrator_change,
    preserve_administrator,
)
from .definitions import Privileges
from .models import Assignment, Privilege, RolePrivilege


class _Deleted(TypedDict):
    status: Literal["deleted"]
    user_id: int


class _Refused(TypedDict):
    status: Literal["forbidden", "not_found", "last_administrator"]


type AssignmentDeletion = _Deleted | _Refused
_OUTCOME: TypeAdapter[AssignmentDeletion] = TypeAdapter(AssignmentDeletion)


def binary_for(session: AsyncSession) -> Path | None:
    # A caller-owned connection can hold uncommitted changes or savepoints.
    if not isinstance(session.bind, AsyncEngine) or session.new or session.dirty or session.deleted:
        return None
    return runtime_binary(RuntimeFeature.AUTHORIZE_ASSIGNMENT_DELETE)


async def delete_assignment(
    assignment_id: int, *, user_id: int, auth_version: int, role_id: int | None,
) -> AssignmentDeletion:
    """Own deletion at the mounted endpoint's committed-write boundary."""
    db = get_db()
    if binary := binary_for(db):
        # The HTTP guard admitted a read-only request context. Release its
        # snapshot before the writer starts and check authority again in SQLx.
        await db.commit()

        async def commit() -> AssignmentDeletion:
            output = await run_postgres_command(
                binary,
                "authorize-delete-assignment",
                {
                    "assignment_id": assignment_id,
                    "actor": {"user_id": user_id, "auth_version": auth_version, "role_id": role_id},
                },
                timeout=30,
            )
            result = _OUTCOME.validate_json(output, strict=True)
            if result["status"] == "deleted":
                await notify_user_access_changed(result["user_id"])
            return result

        return await committed_native_write(commit)

    return await _delete_in_context(
        db, assignment_id, user_id=user_id, auth_version=auth_version, role_id=role_id,
    )


async def _delete_in_context(
    db: AsyncSession,
    assignment_id: int,
    *,
    user_id: int,
    auth_version: int,
    role_id: int | None,
) -> AssignmentDeletion:
    """Older binaries and caller-owned transactions keep equivalent admission."""
    await lock_administrator_change()
    active = await db.scalar(select(UserModel.id).where(
        UserModel.id == user_id, UserModel.is_active.is_(True), UserModel.auth_version == auth_version,
    ).with_for_update(read=True))
    if active is None:
        return {"status": "forbidden"}
    grant = (
        select(Assignment.id)
        .join(RolePrivilege, RolePrivilege.role_id == Assignment.role_id)
        .join(Privilege, Privilege.id == RolePrivilege.privilege_id)
        .where(
            Assignment.user_id == user_id,
            Assignment.deleted_at.is_(None),
            Privilege.code == Privileges.MANAGE_ASSIGNMENT,
        )
    )
    if role_id is not None:
        grant = grant.where(Assignment.role_id == role_id)
    if await db.scalar(grant.limit(1).with_for_update(read=True, of=(Assignment, RolePrivilege, Privilege))) is None:
        return {"status": "forbidden"}

    target = await db.scalar(select(Assignment).where(Assignment.id == assignment_id).with_for_update())
    if target is None:
        return {"status": "not_found"}
    try:
        await preserve_administrator(assignment_id=assignment_id)
    except AdministratorConflictError:
        return {"status": "last_administrator"}
    target_owner = target.user_id
    await db.delete(target)
    await db.commit()
    await notify_user_access_changed(target_owner)
    return {"status": "deleted", "user_id": target_owner}
