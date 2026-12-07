"""Publish canonical Messenger changes to resource-authorized Chat sockets."""

from __future__ import annotations

from uuid import UUID
from collections.abc import Mapping
from typing import Any, Literal

from app.conversation import (
    register_deep_listener,
    register_deep_workspace_access,
    ConversationRuntimeEvent,
    register_activity_listener,
    register_runtime_listener,
    register_document_display_publisher,
    register_repository_display_publisher,
)
from app.code import deep_workspace_context, link_repository, workspace_for_agent
from app.messenger import (
    Interaction,
    interaction_changed,
    Message,
    has_ai_chat_room_access,
    can_view_internal_room,
    chat_member_agent_id,
    chat_member_candidates,
    message_journaled,
    message_received,
    message_sent,
    personal_scope_changed,
    touch_chat_room,
)
from app.voice import (
    VoiceCallInfo,
    VoiceTranscriptionEvent,
    register_voice_call_ended_listener,
    register_voice_transcription_listener,
)
from core import websocket
from core.database import get_db_session
from core.database import get_db
from core.authorize import check_privilege
from core.user import UserModel as User
from app.agent import dialogue_scope_for, management_scope_for
from .push_service import enqueue_message_push


class ChatRoom(websocket.BaseRoom):
    """One canonical Messenger room UUID visible in Chat."""


async def _publish_document_display(room_id: UUID, document_id: UUID) -> None:
    await websocket.emit(
        "chat", "document_show",
        {"room_id": str(room_id), "document_id": str(document_id)},
        room=ChatRoom(room_id),
    )


async def _publish_repository_display(room_id: UUID, workspace_id: UUID, file: str | None, view: str, sequence: str) -> None:
    await websocket.emit("chat", "repository_show", {"room_id": str(room_id),
        "workspace_id": str(workspace_id), "file": file, "view": view, "sequence": sequence}, room=ChatRoom(room_id))


async def _publish(message: Message) -> None:
    if message.messenger_room_id is None:
        return
    # Signal receivers run sequentially. Touching the room in the caller's HTTP
    # session would retain a row lock while the next receiver opens its own
    # admission session and locks the same room, producing a self-deadlock.
    async with get_db_session():
        await touch_chat_room(message.messenger_room_id)
    await _message_changed(message.messenger_room_id, str(message.id), is_new=True)


async def _message_changed(room_id: UUID, message_id: str, *, is_new: bool) -> None:
    data = {"room_id": str(room_id), "message_id": message_id, "is_new": is_new}
    room = ChatRoom(room_id)
    for action in ("personal_message", "message"):
        await websocket.emit("chat", action, data, room=room)


async def _publish_interaction(interaction: Interaction) -> None:
    if not interaction.room_id or not interaction.prompt_message_id:
        return
    try:
        room_id = UUID(interaction.room_id)
    except ValueError:
        return
    await _message_changed(room_id, interaction.prompt_message_id, is_new=False)


async def _publish_activity(round_id: UUID, room_id: UUID) -> None:
    await websocket.emit(
        "chat",
        "activity",
        {"room_id": str(room_id), "round_id": str(round_id)},
        room=ChatRoom(room_id),
    )
    await _publish_personal_activity(room_id)


async def _publish_personal_activity(room_id: UUID) -> None:
    await websocket.emit("chat", "personal_activity", {"room_id": str(room_id)}, room=ChatRoom(room_id))


async def _publish_runtime(room_id: UUID, event: ConversationRuntimeEvent) -> None:
    room = ChatRoom(room_id)
    if not websocket.has_event_interest("chat", "runtime", room=room):
        return
    await websocket.emit(
        "chat",
        "runtime",
        {"room_id": str(room_id), **event.model_dump(mode="json")},
        room=room,
    )


async def _publish_call_ended(call: VoiceCallInfo) -> None:
    room_id = call.conversation_room_id
    if room_id is None:
        return
    await websocket.emit(
        "chat",
        "call",
        {
            "room_id": str(room_id),
            "call_id": call.call_id,
            "status": "ended",
        },
        room=ChatRoom(room_id),
    )


async def _publish_voice_transcription(event: VoiceTranscriptionEvent) -> None:
    await websocket.emit(
        "chat",
        "voice_transcription",
        {
            "room_id": str(event.room_id),
            "transcription_id": str(event.transcription_id),
            "status": event.status,
            "started_at": event.started_at.isoformat(),
            "text": event.text,
            "message_id": (
                str(event.message_id) if event.message_id is not None else None
            ),
        },
        room=ChatRoom(event.room_id),
    )


async def _publish_deep(room_id: UUID) -> None:
    await websocket.emit("chat", "deep", {"room_id": str(room_id)}, room=ChatRoom(room_id))
    await _publish_personal_activity(room_id)


async def _link_deep_checkout(workspace_id: UUID, room_id: UUID, agent_id: int) -> None:
    await link_repository(await workspace_for_agent(workspace_id, agent_id), room_id, None)


def register_events() -> None:
    personal_scope_changed.connect(_publish_personal_scope, required=False)
    register_deep_listener(_publish_deep)
    register_deep_workspace_access(deep_workspace_context, _link_deep_checkout)
    register_repository_display_publisher(_publish_repository_display)
    register_document_display_publisher(_publish_document_display)
    message_journaled.connect(_publish)
    interaction_changed.connect(_publish_interaction, required=False)
    message_journaled.connect(enqueue_message_push)
    message_received.connect(_publish, required=False)
    message_received.connect(enqueue_message_push, required=False)
    message_sent.connect(_publish)
    message_sent.connect(enqueue_message_push)
    register_activity_listener(_publish_activity)
    register_runtime_listener(_publish_runtime)
    register_voice_call_ended_listener(_publish_call_ended)
    register_voice_transcription_listener(_publish_voice_transcription)
    websocket.register_event_authorization("chat", _can_receive_event)
    websocket.register_candidate_filter("chat", "personal_message", _personal_candidates)
    websocket.register_candidate_filter("chat", "personal_activity", _personal_candidates)
    websocket.register_candidate_filter("chat", "scope_changed", _scope_candidates)
    websocket.register_resource_room(
        "chat",
        ChatRoom,
        required_privileges="CHAT_ACCESS",
        authorize=_can_access_room,
        joined_actions=frozenset({"activity", "runtime"}),
    )


async def _can_access_room(user_id: int, resource_id: str) -> bool:
    return await can_access_live_room(user_id, resource_id, voice=True)


async def _personal_candidates(data: Mapping[str, Any], users: set[int]) -> set[int]:
    return await chat_member_candidates(UUID(str(data["room_id"])), users)


async def _publish_personal_scope(user_id: int) -> None:
    await websocket.emit("chat", "scope_changed", {"user_id": user_id})


async def _scope_candidates(data: Mapping[str, Any], users: set[int]) -> set[int]:
    return users.intersection((data["user_id"],))


async def _can_receive_event(user: User, action: str, data: Mapping[str, Any]) -> bool | websocket.AuthorizedEvent:
    if action == "scope_changed":
        return websocket.AuthorizedEvent({}) if user.id == data.get("user_id") else False
    access = await _live_room_access(
        user.id, str(data.get("room_id", "")),
        voice=action in {"call", "voice_transcription"}, personal_only=action in {"personal_message", "personal_activity"},
    )
    if access is None:
        return False
    if action in {"message", "personal_message"}:
        return websocket.AuthorizedEvent({**data, "personal_room": access == "personal"})
    return True


async def can_access_live_room(user_id: int, resource_id: str, *, voice: bool = False) -> bool:
    return await _live_room_access(user_id, resource_id, voice=voice) is not None


async def _live_room_access(
    user_id: int, resource_id: str, *, voice: bool = False, personal_only: bool = False,
) -> Literal["personal", "impersonated"] | None:
    try:
        room_id = UUID(resource_id)
    except ValueError:
        return None
    user = await get_db().get(User, user_id)
    if user is None:
        return None
    if voice and await check_privilege(user, "CHAT_CALL", get_db()):
        if await can_view_internal_room(user_id, room_id):
            return "personal"
    member_agent_id = await chat_member_agent_id(user_id, room_id)
    if member_agent_id is not None:
        if (await dialogue_scope_for(user, get_db(), agent_id=member_agent_id)).allows(member_agent_id):
            return "personal"
        return None
    if personal_only or not await check_privilege(user, "CHAT_IMPERSONATE", get_db()):
        return None
    scope = await management_scope_for(user, get_db())
    return "impersonated" if await has_ai_chat_room_access(room_id, agent_ids=scope.agent_ids) else None


__all__ = ["ChatRoom", "register_events", "can_access_live_room"]
