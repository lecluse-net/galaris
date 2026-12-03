"""Reauthorize saved directory results without executing the directory reads again."""

from collections.abc import Mapping

from pydantic import JsonValue
from sqlalchemy import func, select

from app.services import McpToolContext
from core.database import get_db
from core.team import TeamModel, TeamUserModel
from core.user import UserModel

from .models import Agent, AgentTeam


def _id(value: JsonValue) -> int | None:
    return value if type(value) is int and value > 0 else None


def _items(saved: JsonValue) -> list[dict[str, JsonValue]] | None:
    items = saved.get("items") if isinstance(saved, dict) else None
    if not isinstance(items, list) or len(items) > 500:
        return None
    result = [item for item in items if isinstance(item, dict)]
    return result if len(result) == len(items) else None


async def agent_get(
    _ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue,
) -> bool:
    identity = _id(arguments.get("agent_id"))
    return (
        identity is not None and isinstance(saved, dict) and saved.get("agent_id") == identity
        and isinstance(saved.get("profile"), str)
        and await get_db().scalar(select(Agent.id).where(Agent.id == identity, Agent.deleted_at.is_(None))) is not None
    )


async def agent_list(
    _ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue,
) -> bool:
    items = _items(saved)
    if items is None:
        return False
    ids = {_id(item.get("agent_id")) for item in items}
    if None in ids or any(item.get("agent_id") != item.get("id") for item in items):
        return False
    query = select(Agent.id).where(Agent.id.in_(ids), Agent.deleted_at.is_(None))
    team_id, team_name = arguments.get("team_id"), arguments.get("team_name")
    if team_id is not None or team_name is not None:
        membership = select(AgentTeam.id).join(TeamModel, TeamModel.id == AgentTeam.team_id).where(
            AgentTeam.agent_id == Agent.id, TeamModel.deleted_at.is_(None),
        )
        if team_id is not None:
            if _id(team_id) is None:
                return False
            membership = membership.where(AgentTeam.team_id == team_id)
        if team_name is not None:
            if not isinstance(team_name, str):
                return False
            membership = membership.where(func.lower(TeamModel.name) == team_name.strip().lower())
        query = query.where(membership.exists())
    return not ids or set(await get_db().scalars(query)) == ids


async def team_list(
    _ctx: McpToolContext, _arguments: Mapping[str, JsonValue], saved: JsonValue,
) -> bool:
    items = _items(saved)
    if items is None:
        return False
    ids = {_id(item.get("id")) for item in items}
    if None in ids:
        return False
    query = select(TeamModel.id).where(TeamModel.id.in_(ids), TeamModel.deleted_at.is_(None))
    return not ids or set(await get_db().scalars(query)) == ids


async def team_members(
    _ctx: McpToolContext, arguments: Mapping[str, JsonValue], saved: JsonValue,
) -> bool:
    items = _items(saved)
    identity = _id(arguments.get("team_id"))
    team = saved.get("team") if isinstance(saved, dict) else None
    if items is None or identity is None or not isinstance(team, dict) or team.get("id") != identity:
        return False
    if await get_db().scalar(select(TeamModel.id).where(TeamModel.id == identity, TeamModel.deleted_at.is_(None))) is None:
        return False
    humans: set[int] = set()
    agents: set[int] = set()
    expected_kind = arguments.get("kind")
    for item in items:
        kind, member = item.get("kind"), _id(item.get("id"))
        if member is None or (expected_kind is not None and kind != expected_kind):
            return False
        if kind == "agent" and item.get("agent_id") == member:
            agents.add(member)
        elif kind == "user" and item.get("agent_id") is None:
            humans.add(member)
        else:
            return False
    return (
        (not agents or set(await get_db().scalars(select(AgentTeam.agent_id).join(
            Agent, Agent.id == AgentTeam.agent_id,
        ).where(AgentTeam.team_id == identity, AgentTeam.agent_id.in_(agents), Agent.deleted_at.is_(None)))) == agents)
        and (not humans or set(await get_db().scalars(select(TeamUserModel.user_id).join(
            UserModel, UserModel.id == TeamUserModel.user_id,
        ).where(TeamUserModel.team_id == identity, TeamUserModel.user_id.in_(humans), UserModel.is_active.is_(True)))) == humans)
    )
