"""Apply the HTTP trace scope to WebSocket recipients."""

from collections.abc import Mapping
from typing import Any
from uuid import UUID

from sqlalchemy import or_, select

from core import websocket
from core.database import get_db
from core.user import UserModel
from .models import LLMCall, LLMInference, LLMInferenceAttempt


async def _authorize(user: UserModel, action: str, data: Mapping[str, Any]) -> bool | websocket.AuthorizedEvent:
    from app.agent import management_scope_for
    from . import llm_call_service

    if action == "cleanup" and not data:
        return True
    scope = await management_scope_for(user, get_db())
    if action == "invalidate" or (action == "delete" and set(data) == {"id"}):
        # Temporary coexistence relay. Re-read the same supervision scope
        # for both invalidation and deletion, even for global readers.
        if set(data) != {"id"}:
            return False
        try:
            call_id = UUID(str(data["id"]))
        except ValueError:
            return False
        archived = action == "delete"
        private_call = (
            select(LLMInferenceAttempt.id)
            .join(LLMInference, LLMInference.id == LLMInferenceAttempt.inference_id)
            .where(
                LLMInferenceAttempt.id == LLMCall.inference_attempt_id,
                or_(
                    LLMInference.request["private_document_summary"].astext == "true",
                    LLMInference.authority["source_kind"].astext == "goal_tracking",
                ),
            )
            .exists()
        )
        visible = await get_db().scalar(llm_call_service.apply_agent_scope(
            select(LLMCall.id).where(
                LLMCall.id == call_id,
                LLMCall.deleted_at.is_not(None) if archived else LLMCall.deleted_at.is_(None),
                ~private_call,
            ).execution_options(include_historized=archived),
            None if scope.is_global else scope.agent_ids,
        ))
        if visible is None:
            return False
        return websocket.AuthorizedEvent({"id": str(call_id)} if archived else {})
    if scope.is_global:
        return True
    if action != "delete":
        return await get_db().scalar(llm_call_service.apply_agent_scope(
            select(LLMCall.id).where(LLMCall.id == UUID(str(data["id"]))),
            scope.agent_ids,
        )) is not None

    # The journal hides archived calls. Use their provenance to authorize
    # the removal notification sent to readers of that journal.
    from app.work import Work
    from app.process import ProcessRun
    from app.conversation import ConversationRound
    from app.messenger import Room
    from app.connection import Connection

    if scope.allows(data.get("agent_id")):
        return True
    work_id = data.get("work_id")
    if work_id and scope.allows(await get_db().scalar(
        select(Work.agent_id).where(Work.id == UUID(str(work_id)))
    )):
        return True
    process_id = data.get("process_run_id")
    if process_id and scope.allows(await get_db().scalar(
        select(ProcessRun.launcher_agent_id).where(ProcessRun.id == UUID(str(process_id)))
    )):
        return True
    round_id = data.get("conversation_round_id")
    return bool(round_id and scope.allows(await get_db().scalar(
        select(Connection.agent_id).select_from(ConversationRound)
        .join(Room, Room.id == ConversationRound.room_id)
        .join(Connection, Connection.id == Room.connection_id)
        .where(ConversationRound.id == UUID(str(round_id)))
    )))


def register_events() -> None:
    websocket.register_event_authorization("llm_call", _authorize)
