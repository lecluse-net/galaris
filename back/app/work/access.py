"""Work access for agents: ownership, delegated reads, and explicit administration."""

from sqlalchemy import or_, true
from sqlalchemy.sql.elements import ColumnElement

from app.services.facade import AdministrationScope, administration_scope

from .models import Work


async def work_management_scope(agent_id: int) -> AdministrationScope:
    return await administration_scope(agent_id, "work")


async def agent_work_filter(agent_id: int, *, manage: bool = False, allow_delegation: bool = True) -> ColumnElement[bool]:
    """Membership alone grants no management; explicit administration is scoped."""
    scope = await work_management_scope(agent_id) if allow_delegation else AdministrationScope("personal", frozenset({agent_id}))
    if scope.is_global:
        return true()
    owners = Work.agent_id.in_((scope.agent_ids or frozenset()) | {agent_id})
    return owners if manage else or_(owners, Work.requester_agent_id == agent_id)


async def require_agent_work_access(work: Work, agent_id: int, *, manage: bool = False) -> None:
    if work.agent_id == agent_id:
        return
    if not manage and work.requester_agent_id == agent_id:
        return
    if not (await work_management_scope(agent_id)).allows(work.agent_id):
        raise PermissionError("Work not found in the current agent scope.")
