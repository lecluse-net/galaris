"""Authorize live notifications with the domain's HTTP management scope."""

from collections.abc import Mapping
from typing import Any
from uuid import UUID

from app.agent import management_scope_for
from core import websocket
from core.database import get_db
from core.user import UserModel
from .models import Goal


async def _authorize(user: UserModel, action: str, data: Mapping[str, Any]) -> bool | websocket.AuthorizedEvent:
    scope = await management_scope_for(user, get_db())
    if action == "delete" and set(data) == {"id"}:
        deleted = await get_db().get(
            Goal, UUID(str(data["id"])), execution_options={"include_historized": True},
        )
        if deleted is None or deleted.deleted_at is None or not scope.allows(deleted.agent_id):
            return False
        if deleted.referrer_agent_id is not None and not scope.allows(deleted.referrer_agent_id):
            return False
        return websocket.AuthorizedEvent({
            "id": str(deleted.id), "agent_id": deleted.agent_id, "referrer_agent_id": deleted.referrer_agent_id,
        })
    if action == "delete":
        return scope.allows(data.get("agent_id")) and (
            data.get("referrer_agent_id") is None or scope.allows(data["referrer_agent_id"])
        )
    goal = await get_db().get(Goal, UUID(str(data["id"])))
    if goal is None or not scope.allows(goal.agent_id):
        return False
    if goal.referrer_agent_id is not None and not scope.allows(goal.referrer_agent_id):
        return False
    if action in {"create", "update"} and set(data) == {"id"}:
        # The Rust classification notice carries only an identity. Never
        # replay observers or disclose personal categories to other managers.
        from . import goal_service

        current = await goal_service.get_read(goal.id)
        if current is None:
            return False
        return websocket.AuthorizedEvent(current.model_dump(mode="json", exclude={"category_id"}))
    return True


async def _authorize_settings(_user: UserModel, _action: str, _data: Mapping[str, Any]) -> bool:
    # Core checks GOAL_CONFIG_ACCESS or GOAL_CONFIG_EDIT for this shared configuration.
    return True


async def _authorize_runtime(_user: UserModel, action: str, data: Mapping[str, Any]) -> bool:
    # Runtime viewers have ordinary Goal access. Reject settings payloads,
    # including the full schedule, even if a publisher mislabels an event.
    from .schemas import GoalRuntimeRead

    return action == "update" and set(data) == set(GoalRuntimeRead.model_fields)


def register_events() -> None:
    websocket.register_event_authorization("goal", _authorize)
    websocket.register_event_authorization("goal_settings", _authorize_settings)
    websocket.register_event_authorization("goal_runtime", _authorize_runtime)
