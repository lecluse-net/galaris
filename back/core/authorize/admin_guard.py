"""Preserve a usable administrator while accounts and assignments change."""

import asyncio

from pydantic import TypeAdapter
from sqlalchemy import func, select

from core.database import get_db
from core.i18n import tr
from core.native_runtime import run_core_rule

from .constants import ADMIN_ROLE_CODE
from .models import Assignment, Role

_ADMIN_ACCESS_PRESERVED = TypeAdapter(bool)


class AdministratorConflictError(ValueError):
    """The requested change would remove administrative access."""


async def lock_administrator_change() -> None:
    # Shared with the SQLx assignment transaction and account removal.
    await get_db().execute(select(func.pg_advisory_xact_lock(20_042_655_670_612)))


async def preserve_administrator(
    *, user_id: int | None = None, assignment_id: int | None = None,
) -> None:
    from core.user import UserModel

    db = get_db()
    await lock_administrator_change()
    admins = list((await db.execute(
        select(Assignment.id, Assignment.user_id)
        .join(Role, Role.id == Assignment.role_id)
        .join(UserModel, UserModel.id == Assignment.user_id)
        .where(Role.code == ADMIN_ROLE_CODE, UserModel.is_active.is_(True), Assignment.deleted_at.is_(None))
    )).all())
    outcome = await asyncio.to_thread(run_core_rule, "authorize-administrator", {
        "assignments": [(row.id, row.user_id) for row in admins],
        "user_id": user_id,
        "assignment_id": assignment_id,
    })
    if not _ADMIN_ACCESS_PRESERVED.validate_json(outcome, strict=True):
        raise AdministratorConflictError(await tr("user_api.errors.last_administrator"))


async def preserve_admin_role(role: Role) -> None:
    if role.code == ADMIN_ROLE_CODE:
        raise AdministratorConflictError(await tr("user_api.errors.protected_admin_role"))
