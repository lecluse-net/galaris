"""Agent Work access and the independent policy for admitting peer requests."""

from sqlalchemy import or_, true
from sqlalchemy.sql.elements import ColumnElement

from app.services.facade import AdministrationScope, administration_scope

from .models import Work


class WorkDelegationDeniedError(PermissionError):
    """The Work connection does not authorize this peer request."""


async def require_work_delegation(agent_id: int, target_agent_id: int) -> None:
    from app.agent import get_agent_record, require_peer_interaction
    from app.services.facade import work_delegation_scope

    await require_peer_interaction(agent_id, target_agent_id)
    scope = await work_delegation_scope(agent_id)
    if (target_agent_id != agent_id and scope.level in {"team", "all"} and scope.allows(target_agent_id)
            and await get_agent_record(agent_id) is not None
            and await get_agent_record(target_agent_id) is not None):
        return
    raise WorkDelegationDeniedError("This Work connection does not permit delegation to that agent.")


def is_peer_delegated_child(work: Work) -> bool:
    """A peer request owns a subtree, unlike a leaf materialized by a planner."""
    return (
        work.parent_id is not None
        and work.source_work_id == work.parent_id
        and work.requester_agent_id is not None
        and work.requester_agent_id != work.agent_id
        and (work.data or {}).get("delegated") is True
    )


async def work_management_scope(agent_id: int) -> AdministrationScope:
    return await administration_scope(agent_id, "work")


async def agent_work_filter(agent_id: int, *, manage: bool = False, allow_delegation: bool = True) -> ColumnElement[bool]:
    """Membership alone grants no management; explicit administration is scoped."""
    scope = await work_management_scope(agent_id) if allow_delegation else AdministrationScope("personal", frozenset({agent_id}))
    if scope.is_global:
        return true()
    owners = Work.agent_id.in_((scope.agent_ids or frozenset()) | {agent_id})
    return or_(owners, Work.requester_agent_id == agent_id)


async def require_agent_work_access(work: Work, agent_id: int, *, manage: bool = False) -> None:
    if work.agent_id == agent_id or work.requester_agent_id == agent_id:
        return
    if not (await work_management_scope(agent_id)).allows(work.agent_id):
        raise PermissionError("Work not found in the current agent scope.")
