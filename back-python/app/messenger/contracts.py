"""Stable DTOs for native applications built on canonical Messenger data."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal
from uuid import UUID

from pydantic import BaseModel, Field, JsonValue
from app.services.contracts import McpPresentation

from .document_focus import DocumentFocus as DocumentFocus
from .process_editor_context import PROCESS_EDITOR_CONTEXT_KEY as PROCESS_EDITOR_CONTEXT_KEY
from .process_editor_context import ProcessEditorContext as ProcessEditorContext


# Server-verified desktop tab provenance, separate from the model-visible message.
CHAT_SCREEN_SOURCE_KEY = "chat_desktop_screen_source"
EDITOR_TOOL_SURFACE_KEY = "chat_editor_tool_surface"
COMPOSER_TEXT_FORMAT_KEY = "chat_composer_text_format"
CHAT_EXPECTED_DEEP_KEY = "chat_expected_deep"
ComposerTextFormat = Literal["composer", "composer_with_topic"]


class InternalReplyRejected(PermissionError):
    """The owning operation no longer permits a tentative internal reply."""


def resolve_effective_topic_id(
    message_topic_id: UUID | None,
    *,
    topic_overridden: bool,
    room_topic_id: UUID | None,
) -> UUID | None:
    """Resolve one message Topic without losing its persisted assignment origin."""

    if topic_overridden:
        return message_topic_id
    return room_topic_id or message_topic_id


def _empty_files() -> list[NativeMessengerFile]:
    return []


def _empty_members() -> list[NativeMessengerMember]:
    return []


class NativeMessengerAgent(BaseModel):
    agent_id: int
    connection_id: int
    code: str
    display_name: str
    job_title: str | None = None
    personality_preview: str = ""
    suggested_room_label: str = ""
    active: bool


class NativeMessengerAgentProfile(BaseModel):
    job_title: str | None
    job_description: str | None
    personality: str | None


class NativeMessengerMember(BaseModel):
    id: UUID
    external_id: str
    display_name: str
    avatar_url: str | None = None
    is_ai: bool
    agent_id: int | None = None
    role: str = "member"
    joined_at: datetime | None = None
    muted: bool = False


class NativeMessengerFile(BaseModel):
    id: UUID
    uri: str
    name: str
    mime_type: str
    size_bytes: int | None = None
    kind: str


class NativeInteractionOption(BaseModel):
    id: str
    label: str


class NativeMessengerInteraction(BaseModel):
    """Human-visible choice state, without domain payloads or processing tokens."""

    id: UUID
    reference: str
    title: str
    body: str
    body_html: str | None = None
    process_diagram: dict[str, JsonValue] | None = None
    options: list[NativeInteractionOption]
    free_text: bool
    status: str
    expires_at: datetime | None
    selected_option_id: str | None = None
    can_answer: bool = False
    is_authorization: bool = False


class NativeInteractionAnswer(BaseModel):
    """Display variables for a recorded button answer; the client translates the sentence."""

    title: str
    reference: str
    answer: str


class NativeMessengerMessage(BaseModel):
    id: UUID
    external_id: str
    room_id: UUID
    direction: str
    text: str
    resource_uris: list[str] = Field(default_factory=list[str])
    mcp_presentations: list[McpPresentation] = Field(default_factory=list[McpPresentation])
    deep_submission_id: UUID | None = None
    deep_can_fork: bool = False
    topic_id: UUID | None = None
    topic_overridden: bool = False
    sender: NativeMessengerMember | None = None
    reply_to: str | None = None
    files: list[NativeMessengerFile] = Field(default_factory=_empty_files)
    status: str
    created_at: datetime
    is_mine: bool = False
    interaction: NativeMessengerInteraction | None = None
    interaction_answer: NativeInteractionAnswer | None = None


class NativeMessengerRoom(BaseModel):
    id: UUID
    external_id: str
    label: str
    kind: str
    conversation_type: str
    topic_id: UUID | None = None
    connection_id: int
    agent_id: int
    agent_name: str
    agent_active: bool
    source: str | None = None
    messenger_label: str
    messenger_active: bool
    writable: bool = False
    role: str
    muted: bool
    unread_count: int = 0
    pending_question_until: datetime | None = None
    pending_question_without_deadline: bool = False
    show_last_message: bool = True
    archived: bool = False
    last_message: NativeMessengerMessage | None = None
    members: list[NativeMessengerMember] = Field(default_factory=_empty_members)


class NativeMessengerRoomPage(BaseModel):
    items: list[NativeMessengerRoom]
    total: int = Field(ge=0)
    page: int = Field(ge=1)
    page_size: int = Field(ge=1, le=500)


class ChatParticipant(BaseModel):
    value: str
    label: str


class NativeMessengerMessagePage(BaseModel):
    items: list[NativeMessengerMessage]
    total: int = Field(ge=0)
    page: int = Field(ge=1)
    page_size: int = Field(ge=1, le=500)
    provider_history: bool = False
    history_has_more: bool = False
    history_next_cursor: str | None = None


class MessageResourcePreview(BaseModel):
    uri: str
    deleted: bool = False
    kind: Literal[
        "code",
        "document",
        "memory",
        "work",
        "text",
        "voice",
        "goal",
        "goal_cycle",
        "calendar",
        "process",
        "skill",
        "file",
        "resource",
        "web",
        "youtube",
    ]
    title: str
    subtitle: str = ""
    description: str = ""
    media_type: str = "text/plain"
    content: str | None = None
    content_format: Literal["html", "markdown", "text", "json", "none"] = "none"
    truncated: bool = False
    image_available: bool = False
    download_available: bool = False
    open_mode: Literal["inline", "external"] = "inline"
    external_url: str | None = None
    embed_url: str | None = None
    metadata: dict[str, Any] = Field(default_factory=dict[str, Any])


class NativeMessengerFileAccess(BaseModel):
    id: UUID
    room_id: UUID
    connection_id: int
    name: str
    mime_type: str
    size_bytes: int | None = None
    kind: str


class NativeMessengerConnection(BaseModel):
    connection_id: int
    service_id: int
    service_code: str
    agent_id: int
    agent_code: str
    agent_name: str
    active: bool


class NativeMessengerIdentityMapping(BaseModel):
    service_id: int
    service_code: str
    service_label: str
    source: str
    external_id: str | None = None
    display_name: str | None = None


class ChatViewerAgent(BaseModel):
    agent_id: int
    code: str
    display_name: str


__all__ = [
    "NativeInteractionOption",
    "NativeMessengerInteraction",
    "NativeMessengerAgent",
    "NativeMessengerAgentProfile",
    "ChatViewerAgent",
    "NativeMessengerConnection",
    "NativeMessengerFile",
    "NativeMessengerFileAccess",
    "NativeMessengerMember",
    "NativeMessengerIdentityMapping",
    "NativeMessengerMessage",
    "NativeMessengerMessagePage",
    "MessageResourcePreview",
    "NativeMessengerRoom",
    "NativeMessengerRoomPage",
    "resolve_effective_topic_id",
]
