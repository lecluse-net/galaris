"""Resource-authorized WebSocket projection of ephemeral agent-run events."""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
from typing import Any, cast
from collections.abc import Mapping
from uuid import UUID

from sqlalchemy import select
from loguru import logger

from app.agent import AgentLiveEvent, register_live_listener
from core import websocket
from core.authorize import Privileges
from core.database import get_db
from core.user import UserModel, get_user_record

from .models import Task
from .trace_projection import project_tool_payload


class TaskRunRoom(websocket.BaseRoom):
    """One live Task run, joined by its durable Task UUID."""


@dataclass
class _Publication:
    latest: dict[str, Any] | None
    worker: asyncio.Task[None] | None = None


_publications: dict[tuple[UUID, UUID, UUID | None], _Publication] = {}


async def _drain_publication(
    key: tuple[UUID, UUID, UUID | None], room: TaskRunRoom, publication: _Publication,
) -> None:
    try:
        while (payload := publication.latest) is not None:
            publication.latest = None
            try:
                async with asyncio.timeout(2.0):
                    await websocket.emit("agent_run", "event", payload, room=room)
            except Exception:
                logger.warning("Task progress delivery failed: task={} run={}", key[0], key[1])
    finally:
        _publications.pop(key, None)


def _publish_projection(event: AgentLiveEvent, room: TaskRunRoom, payload: dict[str, Any]) -> None:
    key = (event.task_id, event.run_id, event.attempt_id)
    publication = _publications.get(key)
    if publication is not None:
        # The cumulative snapshot replaces all unfinished progress for this run.
        publication.latest = payload
        return
    publication = _Publication(latest=payload)
    _publications[key] = publication
    publication.worker = asyncio.create_task(
        _drain_publication(key, room, publication), name=f"task-progress:{event.run_id}",
    )


async def _can_read_task(user_id: int, resource_id: str) -> bool:
    from app.agent import management_scope_for

    try:
        task_id = UUID(resource_id)
    except ValueError:
        return False
    user = await get_user_record(user_id)
    if user is None:
        return False
    scope = await management_scope_for(user, get_db())
    agent_id = await get_db().scalar(select(Task.agent_id).where(Task.id == task_id))
    return scope.allows(agent_id)


async def _can_read_event(user: UserModel, action: str, data: Mapping[str, Any]) -> bool:
    from app.agent import management_scope_for

    if action == "cleanup" and not data:
        return True
    scope = await management_scope_for(user, get_db())
    agent_id = data.get("agent_id")
    return isinstance(agent_id, int) and scope.allows(agent_id)


async def publish_task_run(event: AgentLiveEvent) -> None:
    from . import native_live
    from .live_checkpoint import checkpoint_live_event

    room = TaskRunRoom(event.task_id)
    observed = websocket.has_event_interest("agent_run", "event", room=room)
    uses_native_projection = native_live.supported()
    snapshot = None
    try:
        snapshot = await checkpoint_live_event(event, track_fragments=observed)
        if uses_native_projection and snapshot is None:
            # Rust rejected a stale update or buffered a delta. Neither may
            # replace the subscriber's last authoritative snapshot.
            return
        fragment = event.message
        if (snapshot is None and fragment is not None and fragment.stream_id
                and fragment.stream_complete is False
                and (fragment.type == "text" or fragment.tool_name == "thinking")):
            # The next cumulative snapshot carries these fragments. Each emit
            # reauthorizes recipients, so don't hold up the model on every delta.
            return
    except Exception:
        logger.exception("Task activity checkpoint failed: task={} run={}", event.task_id, event.run_id)
        if uses_native_projection:
            return
    if not observed:
        return
    if snapshot is not None:
        if uses_native_projection and snapshot.attempt_id is not None and snapshot.attempt_id != event.attempt_id:
            event = event.model_copy(update={"attempt_id": snapshot.attempt_id})
        data = event.model_dump(mode="json", exclude_none=True, exclude={"message", "result"})
        data["snapshot"] = snapshot.model_dump(mode="json")
        _publish_projection(event, room, data)
        return
    data = event.model_dump(mode="json", exclude_none=True)
    message = data.get("message")
    if isinstance(message, dict):
        message_data = cast(dict[str, object], message)
        message_data["content"] = str(message_data.get("content") or "")[:8_000]
        for field in ("tool_arguments", "tool_result"):
            message_data[field] = project_tool_payload(cast(dict[str, Any] | None, message_data.get(field)))
    result = data.get("result")
    if isinstance(result, dict):
        result_data = cast(dict[str, object], result)
        result_data["prompt"] = ""
        result_data["system_prompt"] = ""
        result_data["result"] = str(result_data.get("result") or "")[:8_000]
        # The terminal snapshot must reconcile live tool cards, including runtimes
        # without invocation IDs. Keep the same bounded projection as live messages.
        for raw_message in cast(list[dict[str, object]], result_data.get("messages", [])):
            raw_message["content"] = str(raw_message.get("content") or "")[:8_000]
            for field in ("tool_arguments", "tool_result"):
                raw_message[field] = project_tool_payload(cast(dict[str, Any] | None, raw_message.get(field)))
        result_data.pop("metadata", None)
    _publish_projection(event, room, data)


def register_events() -> None:
    websocket.register_event_authorization("task", _can_read_event)
    register_live_listener(publish_task_run)
    websocket.register_resource_room(
        "agent_run",
        TaskRunRoom,
        required_privileges=(Privileges.TASK_ACCESS, Privileges.TASK_EDIT),
        authorize=_can_read_task,
        joined_only=True,
    )


__all__ = ["TaskRunRoom", "publish_task_run", "register_events"]
