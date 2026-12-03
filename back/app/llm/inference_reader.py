"""Committed cursor access for the live streams and retained provider replay."""

import json
from collections.abc import Collection
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Literal
from uuid import UUID

from sqlalchemy import select
from pydantic import BaseModel, ConfigDict, Field, JsonValue

from app.agent.contracts import AIResult, AgentUsage
from core.database import NativePostgresError, get_db_session
from core.native_runtime import NativeProcess, RuntimeFeature
from core.util import as_dict, as_list
from . import inference_store
from .contracts import InferenceRead, InferenceRunEvent
from .embedded_runtime import EmbeddedTaskInference
from .inference_transcript import InferenceTranscript, decode_transcript
from .inference_transport import NativeInferenceCommand
from .models import LLMCall, LLMInference

if TYPE_CHECKING:
    from .facade import LegacyTaskTextHistory

type WirePage = tuple[str, list[tuple[int, dict[str, Any]]], AIResult | None]
type ProviderReplayState = Literal["unsubmitted", "completed", "unavailable"]
_command = NativeInferenceCommand("inference-cursor", RuntimeFeature.INFERENCE_CURSOR)


@dataclass(frozen=True)
class _Page:
    attempt_id: UUID
    status: str
    events: list[dict[str, Any]]


class LegacyTaskCompletionAttachment(BaseModel):
    uri: str
    size_bytes: int
    media_type: Literal["image/jpeg"] | None = None


class LegacyTaskReadCompletion(BaseModel):
    model_config = ConfigDict(extra="forbid")

    operation_id: UUID
    tool_call_id: str
    arguments: dict[str, JsonValue]
    saved_id: str
    saved_uri: str
    first_provider_response_id: str
    first_usage: AgentUsage
    first_cost: float
    first_thinking_sha256: str | None = Field(default=None, pattern=r"^[0-9a-f]{64}$")


class LegacyDocumentTaskReadCompletion(LegacyTaskReadCompletion):
    tool_name: Literal["file_read"]
    document_revision: int = Field(ge=1)
    content_sha256: str = Field(pattern=r"^[0-9a-f]{64}$")
    document_page: dict[str, JsonValue] | None = None


class LegacyTaskCompletion(BaseModel):
    inference_id: UUID
    inference_attempt_id: UUID
    source_attempt_id: UUID
    call_id: UUID
    provider_response_id: str
    result: AIResult
    attachment: LegacyTaskCompletionAttachment | tuple[LegacyTaskCompletionAttachment, ...] | None = None
    task_read: (LegacyTaskReadCompletion | LegacyDocumentTaskReadCompletion
                | tuple[LegacyTaskReadCompletion, LegacyTaskReadCompletion] | None) = None


async def _decode(process: NativeProcess) -> _Page:
    response = await process.receive("page", "error", timeout=30)
    if response["kind"] == "error":
        message = str(response["message"])
        if response["code"] == "missing":
            raise LookupError(message)
        if response["code"] == "invalid":
            raise ValueError(message)
        raise NativePostgresError(message)
    events: list[dict[str, Any]] = []
    while (frame := await process.receive(
        "message", "wire", "result", "end", timeout=30,
    ))["kind"] != "end":
        frame["payload"] = await _payload(process, frame)
        events.append(frame)
    return _Page(UUID(response["attempt_id"]), str(response["status"]), events)


async def _payload(process: NativeProcess, frame: dict[str, Any]) -> Any:
    size = frame["size"]
    if type(size) is not int or size < 1:
        raise RuntimeError("The Rust inference reader returned an invalid payload length.")
    return json.loads(await process.reader.readexactly(size))


async def _projection(process: NativeProcess) -> Any:
    frame = await process.receive("projection", "error", timeout=30)
    if frame["kind"] == "error":
        if frame["code"] == "missing":
            raise LookupError(str(frame["message"]))
        raise NativePostgresError(str(frame["message"]))
    return await _payload(process, frame)


async def snapshot(inference_id: UUID) -> InferenceRead:
    feature = RuntimeFeature.INFERENCE_ADMISSION
    if not _command.supported(feature):
        async with get_db_session():
            return await inference_store.read(inference_id)
    value = await _command.call({
        "operation": "snapshot", "inference_id": str(inference_id),
    }, _projection, feature=feature)
    return InferenceRead.model_validate(value)


async def transcript(inference_id: UUID, attempt_id: UUID) -> InferenceTranscript:
    """Return a committed transcript for this exact attempt, never redispatching it."""
    feature = RuntimeFeature.INFERENCE_TRANSCRIPT
    if not _command.supported(feature):
        async with get_db_session():
            return await inference_store.transcript(inference_id, attempt_id)
    value = await _command.call({
        "operation": "transcript", "inference_id": str(inference_id), "attempt_id": str(attempt_id),
    }, _projection, feature=feature)
    return decode_transcript(value)


async def has_detached_mistral_task_call(origin: EmbeddedTaskInference) -> bool:
    """Classify old call provenance, without claiming that the wire is recoverable."""
    async with get_db_session() as db:
        call = await db.scalar(select(LLMCall.id).where(
            LLMCall.task_id == origin.task_id, LLMCall.agent_run_id == origin.run_id,
            LLMCall.agent_id == origin.agent_id, LLMCall.llm_id == origin.model_id,
            LLMCall.purpose == origin.purpose, LLMCall.provider_code == "mistral",
            LLMCall.effective_model == "mistral-small-2503", LLMCall.is_subscription.is_(False),
        ).limit(1).execution_options(include_historized=True))
    return call is not None


async def legacy_task_completion(
    origin: EmbeddedTaskInference, *, document_png: bool = False, document_png_group: bool = False, task_read: bool = False,
    document_task_read: bool = False, document_page_task_read: bool = False, detached_text: bool = False,
    task_text_history: "LegacyTaskTextHistory | None" = None,
    sequential_task_reads: bool = False,
) -> LegacyTaskCompletion | None:
    """Observe the original exchange under the current Task lease, with no submission."""
    allow_jpeg = (
        document_png_group and _command.supported(RuntimeFeature.LEGACY_MIXED_DOCUMENT_IMAGE_TASK_COMPLETION)
    )
    if ((document_task_read and not task_read) or (document_page_task_read and not document_task_read)
            or (detached_text and (task_read or document_png or document_png_group))
            or (task_text_history is not None and not detached_text)):
        return None
    allow_chat_task_read = task_read and not document_task_read and _command.supported(RuntimeFeature.LEGACY_CHAT_TASK_READ_COMPLETION)
    if sequential_task_reads and not allow_chat_task_read:
        return None
    if document_page_task_read:
        feature = RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION
    elif document_task_read:
        feature = RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_COMPLETION
    elif allow_chat_task_read:
        feature = RuntimeFeature.LEGACY_CHAT_TASK_READ_COMPLETION
    elif task_read:
        feature = RuntimeFeature.LEGACY_TASK_READ_COMPLETION
    elif allow_jpeg:
        feature = RuntimeFeature.LEGACY_MIXED_DOCUMENT_IMAGE_TASK_COMPLETION
    elif document_png_group:
        feature = RuntimeFeature.LEGACY_PNG_GROUP_TASK_COMPLETION
    else:
        feature = RuntimeFeature.LEGACY_PNG_TASK_COMPLETION if document_png else RuntimeFeature.LEGACY_TASK_COMPLETION
    if not _command.supported(feature):
        return None
    try:
        value = await _command.call({
            "operation": "legacy_task_completion",
            "task_id": str(origin.task_id), "current_attempt_id": str(origin.attempt_id),
            "run_id": str(origin.run_id), "agent_id": origin.agent_id,
            "model_id": origin.model_id, "model_code": origin.model_code,
            **({"document_png": True} if document_png or document_png_group else {}),
            **({"document_png_group": True} if document_png_group else {}),
            **({"allow_document_jpeg": True} if allow_jpeg else {}),
            **({"task_read": True} if task_read else {}),
            **({"allow_chat_task_read": True} if allow_chat_task_read else {}),
            **({"document_task_read": True} if document_task_read else {}),
            **({"document_page_task_read": True} if document_page_task_read else {}),
            **({"detached_text": True} if detached_text else {}),
            **({"task_text_history": task_text_history} if task_text_history is not None else {}),
            **({"sequential_task_reads": True} if sequential_task_reads else {}),
        }, _projection, feature=feature)
    except LookupError:
        return None
    return LegacyTaskCompletion.model_validate(value)


async def _legacy_replay_state(inference_id: UUID) -> ProviderReplayState:
    async with get_db_session() as db:
        status = await db.scalar(select(LLMInference.status).where(LLMInference.id == inference_id))
    return "unsubmitted" if status is None else "completed" if status == "completed" else "unavailable"


async def replay_state(inference_id: UUID) -> ProviderReplayState:
    feature = RuntimeFeature.HARNESS_LOOP_REPLAY
    if not _command.supported(feature):
        return await _legacy_replay_state(inference_id)
    state: object = await _command.call({
        "operation": "replay_state", "inference_id": str(inference_id),
    }, _projection, feature=feature)
    if state == "unsubmitted":
        return "unsubmitted"
    if state == "completed":
        return "completed"
    if state == "unavailable":
        return "unavailable"
    raise NativePostgresError("Invalid native provider replay state.")


async def pending(exclude: Collection[UUID]) -> list[inference_store.PendingAdmission]:
    feature = RuntimeFeature.INFERENCE_ADMISSION
    if not _command.supported(feature):
        async with get_db_session():
            return await inference_store.pending_admissions(exclude=exclude)
    value = await _command.call({
        "operation": "pending", "exclude": [str(key) for key in exclude],
    }, _projection, feature=feature)
    rows = [inference_store.PendingProjection.model_validate(row) for row in as_list(value)]
    if not rows:
        return []
    async with get_db_session():
        return await inference_store.project_pending(rows)


def start() -> None:
    _command.start()


async def stop() -> None:
    await _command.stop()


async def _read(
    stream: Literal["message", "wire"],
    inference_id: UUID, attempt_id: UUID | None, cursor: int, limit: int,
) -> _Page | None:
    if cursor < 0 or not 1 <= limit <= 500:
        raise ValueError("Invalid inference cursor or page size.")
    request: dict[str, object] = {
        "stream": stream,
        "inference_id": str(inference_id),
        "attempt_id": str(attempt_id) if attempt_id is not None else None,
        # Journal sequences are PostgreSQL integers. Larger cursors are valid
        # and already past every sequence the database can represent.
        "after_sequence": min(cursor, 2_147_483_647),
        "limit": limit,
    }
    if not _command.supported():
        return None  # Older development images only.
    return await _command.call(request, _decode)


async def messages(
    inference_id: UUID, attempt_id: UUID | None, cursor: int, limit: int = 500,
) -> tuple[UUID, str, list[InferenceRunEvent]]:
    page = await _read("message", inference_id, attempt_id, cursor, limit)
    if page is None:
        async with get_db_session():
            attempt_id = attempt_id or (await inference_store.read(inference_id)).attempts[-1].id
            status, events = await inference_store.read_event_batch(inference_id, attempt_id, cursor, limit)
            return attempt_id, status, events
    return page.attempt_id, page.status, [
        InferenceRunEvent.model_validate({
            "inference_id": inference_id,
            "attempt_id": page.attempt_id,
            "sequence": event["sequence"],
            "kind": event["kind"],
            "call_id": event["call_id"],
            event["kind"]: event["payload"],
        })
        for event in page.events
    ]


async def wire(inference_id: UUID, attempt_id: UUID, cursor: int) -> WirePage:
    page = await _read("wire", inference_id, attempt_id, cursor, 500)
    if page is None:
        async with get_db_session():
            return await inference_store.read_wire_batch(inference_id, attempt_id, cursor)
    events: list[tuple[int, dict[str, Any]]] = []
    result: AIResult | None = None
    for event in page.events:
        if event["kind"] == "result":
            result = AIResult.model_validate(event["payload"])
        else:
            events.append((event["sequence"], as_dict(event["payload"])))
    return page.status, events, result
