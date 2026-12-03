"""Committed read model for the browser's active-role privileges."""

from pydantic import TypeAdapter
from sqlalchemy import select

from core.database import get_db, run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel

from .models import Assignment, Privilege, RolePrivilege

_CODES = TypeAdapter(list[str])


async def active_role_codes(user_id: int, role_id: int) -> list[str]:
    """Resolve the current grants, never other roles or a revoked assignment.

    Only the standalone read endpoint uses this boundary. In-transaction
    checks still use the caller's session and can observe uncommitted changes.
    """
    binary = runtime_binary(RuntimeFeature.AUTHORIZE_ROLE_PRIVILEGES)
    if binary is not None:
        output = await run_postgres_command(
            binary, "authorize-role-privileges",
            {"user_id": user_id, "role_id": role_id}, timeout=15,
        )
        return _CODES.validate_json(output, strict=True)

    # Keep hot reload on pre-migration development images. A failed native
    # operation must propagate instead of silently switching backends.
    statement = (
        select(Privilege.code)
        .join(RolePrivilege, RolePrivilege.privilege_id == Privilege.id)
        .join(Assignment, Assignment.role_id == RolePrivilege.role_id)
        .join(UserModel, UserModel.id == Assignment.user_id)
        .where(
            Assignment.user_id == user_id,
            Assignment.role_id == role_id,
            Assignment.deleted_at.is_(None),
            UserModel.is_active.is_(True),
        )
        .order_by(Privilege.code)
    )
    return list(await get_db().scalars(statement))
