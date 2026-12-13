"""HTTP contracts for the Chat application."""

from __future__ import annotations

from datetime import datetime
from typing import Literal
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field, RootModel, model_validator

from app.agent.contracts import ReasoningEffort
from app.conversation import ConversationControlAction
from app.messenger.contracts import ComposerTextFormat, DocumentFocus, ProcessEditorContext
from app.messenger import (
    ChatViewerAgent,
    NativeMessengerAgent,
    NativeMessengerAgentProfile,
    NativeMessengerMessage,
    NativeMessengerMessagePage,
    NativeMessengerIdentityMapping,
    NativeMessengerRoom,
    NativeMessengerRoomPage,
)
from app.services.facade import ConnectedExternalService


class ChatStatus(BaseModel):
    enabled: bool
    chat_enabled: bool
    max_attachment_bytes: int = Field(ge=1)
    page_sizes: list[int] = Field(default_factory=lambda: [10, 20, 50, 100, 500])


class DocumentConversationPreference(BaseModel):
    model_config = ConfigDict(extra="forbid")

    room_id: UUID | None


class ConversationControlCommand(BaseModel):
    model_config = ConfigDict(extra="forbid")
    action: ConversationControlAction
    expected_attempt: int = Field(ge=0)


class RecipientCatalog(BaseModel):
    agents: list[NativeMessengerAgent]
    total: int


class ChatAgentProfile(NativeMessengerAgentProfile):
    external_services: list[ConnectedExternalService]


ChatCommandCode = Literal[
    "deep",
    "work",
    "exec",
    "plan",
    "standard",
    "high",
    "effort",
    "approve",
]

class ChatCommandCatalog(BaseModel):
    commands: list[ChatCommandCode]


class RoomCreate(BaseModel):
    model_config = ConfigDict(extra="forbid", str_strip_whitespace=True)

    agent_id: int = Field(gt=0)
    document_id: UUID | None = None
    label: str | None = Field(default=None, min_length=1, max_length=500)
    topic_id: UUID | None = None
    show_last_message: bool = True


class RoomPreferencesUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid", str_strip_whitespace=True)

    label: str = Field(min_length=1, max_length=500)
    show_last_message: bool


class RoomTopicUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    topic_id: UUID | None = None


class IdentityMappingUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    external_id: str = Field(min_length=1, max_length=512)


class AttachmentResourceUris(RootModel[list[str]]):
    """A JSON array carried as one multipart field, rather than repeated fields."""

    root: list[str] = Field(max_length=20)


class MessageCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    client_message_id: UUID
    draft_revision: int | None = Field(default=None, ge=0)
    draft_file_keys: list[UUID] | None = Field(default=None, max_length=20)
    text: str = Field(default="", max_length=100_000)
    text_format: ComposerTextFormat | None = None
    expected_deep: bool | None = None
    resource_uris: list[str] = Field(default_factory=list[str], max_length=20)
    language: str = Field(default="", max_length=10)
    topic_id: UUID | None = None
    reply_to_message_id: UUID | None = None
    reasoning_effort_override: ReasoningEffort | None = None
    work_requested: bool = False
    displayed_document_id: UUID | None = None
    displayed_repository_id: UUID | None = None
    document_focus: DocumentFocus | None = None
    process_editor_context: ProcessEditorContext | None = None
    document_editor: bool = False
    project_task_id: int | None = Field(default=None, gt=0, le=2147483647)

    @model_validator(mode="after")
    def require_content(self) -> MessageCreate:
        if not self.text.strip() and not self.resource_uris and self.draft_revision is None and not self.draft_file_keys:
            raise ValueError("A message needs text or attachments")
        return self


class InteractionAnswer(BaseModel):
    model_config = ConfigDict(extra="forbid")

    option_id: str = Field(min_length=1, max_length=500)


class ConversationDocumentCreate(BaseModel):
    model_config = ConfigDict(extra="forbid", str_strip_whitespace=True)

    title: str = Field(min_length=1, max_length=500)


class MessageTopicUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    topic_id: UUID
    scope: Literal["message", "following_same_topic"] = "message"


class MessageTopicUpdateResult(BaseModel):
    updated_messages: int = Field(ge=0)


class ReadMarker(BaseModel):
    message_id: UUID | None = None


class MuteUpdate(BaseModel):
    muted: bool


class ArchiveUpdate(BaseModel):
    archived: bool


class MutationResult(BaseModel):
    ok: bool = True


class ChatInboxSummary(BaseModel):
    unread_count: int = Field(ge=0)
    pending_question_count: int = Field(ge=0)
    pending_question_next_expiry: datetime | None = None


class PushConfiguration(BaseModel):
    available: bool
    public_key: str = ""


class PushSubscriptionKeys(BaseModel):
    model_config = ConfigDict(extra="forbid")

    p256dh: str = Field(min_length=1, max_length=512)
    auth: str = Field(min_length=1, max_length=512)


class PushSubscriptionCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    endpoint: str = Field(min_length=1, max_length=4_096)
    expiration_time: float | None = Field(default=None, ge=0)
    keys: PushSubscriptionKeys


class PushSubscriptionDelete(BaseModel):
    model_config = ConfigDict(extra="forbid")

    endpoint: str = Field(min_length=1, max_length=4_096)


class PushSubscriptionRead(BaseModel):
    id: UUID
    enabled: bool


class DictationResult(BaseModel):
    text: str


class MessageSpeechStatus(BaseModel):
    available_agent_ids: list[int]


class EmojiUse(BaseModel):
    model_config = ConfigDict(extra="forbid")

    emoji: str = Field(min_length=1, max_length=64)


class FrequentEmojiList(BaseModel):
    items: list[str]
    limit: int = 25


class WebRtcOffer(BaseModel):
    sdp: str = Field(min_length=1, max_length=1_000_000)
    type: Literal["offer"] = "offer"
    language: str = Field(default="fr", min_length=2, max_length=10)


class WebRtcIceCandidate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    candidate: str | None = Field(
        default=None,
        max_length=16_384,
        pattern=r"^candidate:.+",
    )
    sdp_mid: str | None = Field(default=None, max_length=128)
    sdp_m_line_index: int | None = Field(default=None, ge=0, le=1_024)


class WebRtcIceCandidateBatch(BaseModel):
    model_config = ConfigDict(extra="forbid")

    candidates: list[WebRtcIceCandidate] = Field(min_length=1, max_length=50)


class WebRtcAnswer(BaseModel):
    call_id: str
    sdp: str
    type: str
    created: bool


class ActiveCall(BaseModel):
    call_id: str
    started_at: float


class WebRtcIceServer(BaseModel):
    urls: list[str]
    username: str | None = None
    credential: str | None = None


class VoiceCallStatus(BaseModel):
    available: bool
    ice_servers: list[WebRtcIceServer]


__all__ = [
    "ActiveCall",
    "ChatStatus",
    "ChatInboxSummary",
    "ChatCommandCatalog",
    "ChatCommandCode",
    "ChatViewerAgent",
    "DictationResult",
    "EmojiUse",
    "FrequentEmojiList",
    "IdentityMappingUpdate",
    "MessageCreate",
    "MessageSpeechStatus",
    "MessageTopicUpdate",
    "MessageTopicUpdateResult",
    "MutationResult",
    "PushConfiguration",
    "PushSubscriptionCreate",
    "PushSubscriptionDelete",
    "PushSubscriptionKeys",
    "PushSubscriptionRead",
    "MuteUpdate",
    "NativeMessengerMessage",
    "NativeMessengerMessagePage",
    "NativeMessengerIdentityMapping",
    "NativeMessengerRoom",
    "NativeMessengerRoomPage",
    "ReadMarker",
    "ReasoningEffort",
    "RecipientCatalog",
    "RoomCreate",
    "RoomPreferencesUpdate",
    "RoomTopicUpdate",
    "WebRtcAnswer",
    "WebRtcIceCandidate",
    "WebRtcIceCandidateBatch",
    "WebRtcIceServer",
    "WebRtcOffer",
    "VoiceCallStatus",
]
