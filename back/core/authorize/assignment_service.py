"""Transactional role assignment operations."""

import asyncio
from collections.abc import Sequence

from pydantic import TypeAdapter
from sqlalchemy import select

from core.database import get_db
from core.i18n import tr
from core.native_runtime import RuntimeFeature, run_core_rule

from .models import Assignment, Role


_INITIAL_ASSIGNMENTS = TypeAdapter(list[tuple[int, bool]] | None)
_DEFAULT_ASSIGNMENTS = TypeAdapter(list[bool] | None)


async def assigned_roles_by_user(user_ids: Sequence[int]) -> dict[int, list[Role]]:
    if not user_ids:
        return {}
    rows = await get_db().execute(
        select(Assignment.user_id, Role)
        .join(Role, Role.id == Assignment.role_id)
        .where(Assignment.user_id.in_(user_ids))
        .order_by(Role.code, Role.id)
    )
    roles: dict[int, list[Role]] = {}
    for user_id, role in rows:
        roles.setdefault(user_id, []).append(role)
    return roles


async def assign_initial_roles(
    user_id: int, role_ids: Sequence[int], default_role_id: int | None,
) -> None:
    db = get_db()
    roles = list(await db.scalars(
        select(Role.id).where(Role.id.in_(role_ids)).with_for_update(read=True, key_share=True)
    ))
    result = await asyncio.to_thread(run_core_rule, "authorize-assignments", {
        "operation": "initial", "requested": list(role_ids), "available": roles, "default_role": default_role_id,
    }, feature=RuntimeFeature.MFA_AND_ROLE_ASSIGNMENTS)
    plan = _INITIAL_ASSIGNMENTS.validate_json(result, strict=True)
    if plan is None:
        raise LookupError(await tr("authorize_api.errors.role_not_found"))
    planned_roles = {role_id for role_id, _ in plan}
    if planned_roles != set(role_ids) or len(planned_roles) != len(plan):
        raise RuntimeError("The native authorization engine returned an invalid initial assignment plan")
    db.add_all([
        Assignment(user_id=user_id, role_id=role_id, is_default=is_default)
        for role_id, is_default in plan
    ])


async def set_default_assignment(target: Assignment) -> None:
    from core.user import UserModel

    db = get_db()
    user_id = target.user_id
    # Serialize default changes per account, including inserts that request a default.
    with db.no_autoflush:
        await db.scalar(select(UserModel.id).where(UserModel.id == user_id).with_for_update(key_share=True))
    assignments = list(await db.scalars(
        select(Assignment).where(Assignment.user_id == user_id).with_for_update()
        .execution_options(populate_existing=True)
    ))
    result = await asyncio.to_thread(run_core_rule, "authorize-assignments", {
        "operation": "default", "assignments": [assignment.id for assignment in assignments], "target": target.id,
    }, feature=RuntimeFeature.MFA_AND_ROLE_ASSIGNMENTS)
    plan = _DEFAULT_ASSIGNMENTS.validate_json(result, strict=True)
    if plan is None:
        raise LookupError(await tr("authorize_api.errors.assignment_not_found"))
    if len(plan) != len(assignments):
        raise RuntimeError("The native authorization engine returned an incomplete assignment plan")
    for assignment, is_default in zip(assignments, plan, strict=True):
        assignment.is_default = is_default
