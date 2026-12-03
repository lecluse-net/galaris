"""Finish one read-only historical Task continuation from its durable provider exchange."""

from dataclasses import replace
from hashlib import sha256
import json
from typing import Literal, cast
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field, JsonValue, ValidationError

from app.agent import HarnessCheckpointError, message_prompt, strip_leading_message_metadata
from app.agent.contracts import AgentRunRequest, ExecutionResult, TaskMessage
from app.file_share import ResourceContext, accessible_resource_info
from app.llm.facade import (
    EmbeddedTaskInference, LegacyTaskTextHistory, has_detached_mistral_task_call, read_legacy_task_completion,
)
from app.services.facade import can_release_legacy_document_read, can_release_legacy_task_get
from core.database import release_db_transaction
from core.native_runtime import RuntimeFeature, runtime_binary

from .checkpoint import (
    historical_document_read_checkpoint, historical_sequential_task_read_checkpoint,
    historical_task_read_checkpoint, historical_task_read_pair_checkpoint,
)
from .rust_task_attachments import admitted_task_png_manifest


def historical_task_resume(request: AgentRunRequest) -> bool:
    return (
        request.driver_code == "internal" and request.task_id is not None and request.attempt_id is not None
        and request.save_checkpoint is not None and not request.task_data.get("conversation_only")
        and request.resume_checkpoint is not None and request.resume_checkpoint.driver_code == "internal"
    )


def _document_png_uris(request: AgentRunRequest) -> tuple[str, ...]:
    if request.attachments or request.conversation_history:
        return ()
    manifest = admitted_task_png_manifest(request.task_data, max_files=4)
    return manifest.groups[0].uris if manifest is not None else ()


def _origin(request: AgentRunRequest) -> EmbeddedTaskInference | None:
    if request.task_id is None or request.attempt_id is None:
        return None
    return EmbeddedTaskInference(
        task_id=request.task_id, attempt_id=request.attempt_id, run_id=request.run_id, agent_id=request.agent_id,
        model_id=request.model.id, model_code=request.model.code, reasoning_effort=request.model.reasoning_effort,
        executor_profile_effort=request.model.executor_profile_effort,
    )


async def _require_image_access(request: AgentRunRequest, attachment: object) -> None:
    uris = _document_png_uris(request)
    # Keep PNG receipts byte-compatible. A JPEG carries its own MIME, so older
    # hosts will reject it instead of skipping its authorization.
    receipts = cast(list[object], attachment) if isinstance(attachment, list) else [attachment]
    if not uris or len(uris) != len(receipts) or isinstance(attachment, list) != (len(uris) > 1):
        raise HarnessCheckpointError("The original internal Task does not match the retained attachment.")
    context = ResourceContext(request.agent_id, "internal", task_id=request.task_id)
    contains_png = False
    try:
        for uri, raw in zip(uris, receipts, strict=True):
            if not isinstance(raw, dict):
                raise HarnessCheckpointError("The recovered internal Task attachment receipt is invalid.")
            receipt = cast(dict[str, object], raw)
            size = receipt.get("size_bytes")
            media_type = receipt.get("media_type", "image/png")
            if (
                receipt.get("uri") != uri or type(size) is not int or size <= 0
                or media_type not in ("image/png", "image/jpeg")
            ):
                raise HarnessCheckpointError("The original internal Task does not match the retained attachment.")
            contains_png |= media_type == "image/png"
            info = await accessible_resource_info(context, uri, "read")
            if info is None or info.uri != uri or info.is_collection or info.media_type != media_type or info.size != size:
                label = "JPEG" if media_type == "image/jpeg" else "PNG"
                raise HarnessCheckpointError(f"The original internal Task {label} is not readable.")
        if not contains_png:
            raise HarnessCheckpointError("The recovered internal Task image group contains no PNG.")
    finally:
        await release_db_transaction()


class _TaskReadReceipt(BaseModel):
    model_config = ConfigDict(extra="forbid")

    operation_id: UUID
    tool_call_id: str
    arguments: dict[str, JsonValue]
    saved_id: str
    saved_uri: str
    first_provider_response_id: str


class _DocumentReadReceipt(_TaskReadReceipt):
    tool_name: Literal["file_read"]
    document_revision: int = Field(ge=1)
    content_sha256: str = Field(pattern=r"^[0-9a-f]{64}$")
    document_page: dict[str, JsonValue] | None = None


async def _require_read_access(origin: EmbeddedTaskInference, raw: object, *, sequential: bool = False) -> None:
    if isinstance(raw, list):
        pair = cast(list[object], raw)
        if len(pair) != 2:
            raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.")
        try:
            first, second = (_TaskReadReceipt.model_validate(item) for item in pair)
        except ValidationError:
            raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.") from None
        if (first.operation_id == second.operation_id or first.tool_call_id == second.tool_call_id
                or first.saved_id == second.saved_id
                or (first.first_provider_response_id != second.first_provider_response_id) != sequential):
            raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.")
        for read in (first, second):
            await _require_read_receipt(origin, read)
        return
    if sequential:
        raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.")
    try:
        has_document = isinstance(raw, dict) and cast(dict[str, object], raw).get("tool_name") == "file_read"
        receipt = (_DocumentReadReceipt.model_validate(raw) if has_document else _TaskReadReceipt.model_validate(raw))
    except ValidationError:
        raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.") from None
    await _require_read_receipt(origin, receipt)


async def _require_read_receipt(origin: EmbeddedTaskInference, receipt: _TaskReadReceipt) -> None:
    await origin.authorize()
    try:
        if isinstance(receipt, _DocumentReadReceipt):
            authorized = await can_release_legacy_document_read(
                origin.agent_id, origin.task_id, receipt.operation_id, receipt.arguments,
                saved_id=receipt.saved_id, saved_uri=receipt.saved_uri,
                revision=receipt.document_revision, content_sha256=receipt.content_sha256,
                document_page=receipt.document_page,
            )
        else:
            authorized = await can_release_legacy_task_get(
                origin.agent_id, origin.task_id, receipt.operation_id, receipt.arguments,
                saved_id=receipt.saved_id, saved_uri=receipt.saved_uri,
            )
        if not authorized:
            raise HarnessCheckpointError("The original historical Task read is no longer authorized.")
        await origin.authorize_tool_dispatch()
    finally:
        await release_db_transaction()


async def authorize_completed_legacy_sources(request: AgentRunRequest) -> None:
    """Recheck the source when delivery of a recovered result was not acknowledged."""
    checkpoint = request.resume_checkpoint
    source: object = checkpoint.data.get("legacy_completed_exchange") if checkpoint is not None else None
    if not isinstance(source, dict):
        return
    source = cast(dict[str, object], source)
    if not {"attachment", "task_read", "detached_text"} & source.keys():
        return
    origin = _origin(request)
    if origin is None:
        raise HarnessCheckpointError("The recovered internal Task source receipt is invalid.")
    if "detached_text" in source:
        if source["detached_text"] is not True or {"attachment", "task_read"} & source.keys():
            raise HarnessCheckpointError("The recovered internal Task source receipt is invalid.")
        try:
            await origin.authorize()
            if "task_text_history_sha256" in source:
                history = _task_text_history(request)
                if history is None or _text_history_fingerprint(history) != source["task_text_history_sha256"]:
                    raise HarnessCheckpointError("The original Task text history is no longer available.")
        finally:
            await release_db_transaction()
        return
    if "task_read" in source:
        sequential = source.get("sequential_task_reads", False)
        if "attachment" in source or type(sequential) is not bool:
            raise HarnessCheckpointError("The recovered internal Task source receipt is invalid.")
        await _require_read_access(origin, source["task_read"], sequential=sequential)
        return
    await origin.authorize()
    await _require_image_access(request, source["attachment"])


def historical_exchange_recovery_required(request: AgentRunRequest) -> bool:
    return _historical_read_tool(request) is not None or _detached_text_candidate(request)


def _detached_text_candidate(request: AgentRunRequest, *, chat: bool = False, prior_pair: bool = False) -> bool:
    # Identify a candidate only. Rust binds the archived Task/attempt and the
    # full request/response proof, including the original completed stream.
    checkpoint = request.resume_checkpoint
    if (checkpoint is None or checkpoint.status != "interrupted" or checkpoint.data.get("version") != 5
            or checkpoint.data.get("execution_strategy") != "direct" or checkpoint.data.get("effects") != []):
        return False
    raw: object = checkpoint.data.get("message_history")
    history = cast(list[object], raw) if isinstance(raw, list) else []
    if len(history) != (4 if prior_pair else 2) or not (isinstance(history[-2], dict) and isinstance(history[-1], dict)):
        return False
    user, reply = cast(dict[str, object], history[-2]), cast(dict[str, object], history[-1])
    parts = reply.get("parts")
    if user.get("kind") != "request" or reply.get("kind") != "response" or not isinstance(parts, list):
        return False
    entries = cast(list[object], parts)
    for raw_part in entries:
        if isinstance(raw_part, dict):
            part = cast(dict[str, object], raw_part)
            if part.get("part_kind") == "text":
                item = part.get("id")
                if (chat and item is None) or (not chat and isinstance(item, str) and item):
                    return True
    return False


def _task_text_history_scope(request: AgentRunRequest) -> bool:
    return not request.sender_is_ai and all(value is None for value in (
        request.messenger_connection_id, request.message_platform, request.message_group_id, request.deep_session_id,
        request.parent_task_id, request.source_task_id, request.requester_agent_id,
    ))


def _task_text_history(request: AgentRunRequest) -> LegacyTaskTextHistory | None:
    # This is the history authored into the Task itself, never a fetched room,
    # an attachment or the continuation of an already-dispatched model call.
    if not _task_text_history_scope(request) or len(request.conversation_history) != 2:
        return None
    try:
        user, assistant = (TaskMessage.model_validate(row) for row in request.conversation_history)
    except ValidationError:
        return None
    if user.sender_is_ai or user.sender_agent_id is not None or not assistant.sender_is_ai or assistant.sender_agent_id != request.agent_id:
        return None
    pair = (user, assistant)
    for msg in pair:
        if (not msg.text.strip() or len(msg.text) > 12_000 or len(msg.sender_display_name) > 256 or msg.timestamp != 0
                or any((msg.platform, msg.service_code, msg.room_external_id, msg.external_message_id,
                        msg.sender_external_id, msg.sender_contact_label, msg.recipient_external_id,
                        msg.resource_references, msg.file_ids, msg.attachments))
                or any(value is not None for value in (msg.service_id, msg.room_id, msg.messenger_message_id, msg.sender_id,
                        msg.sender_contact_id, msg.recipient_id, msg.reply_to_external_id))):
            return None
    return {
        "messages": (user.model_dump(mode="json"), assistant.model_dump(mode="json")),
        "rendered": (
            message_prompt(user, self_agent_id=request.agent_id, self_external_id="galaris-bot").strip(),
            message_prompt(assistant, self_agent_id=request.agent_id, self_external_id="galaris-bot").strip(),
        ),
    }


def _text_history_fingerprint(history: LegacyTaskTextHistory) -> str:
    return sha256(json.dumps(history, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def _historical_v4_task_read_candidate(request: AgentRunRequest) -> bool:
    checkpoint = request.resume_checkpoint
    if (checkpoint is None or checkpoint.driver_code != "internal" or checkpoint.data.get("version") != 4
            or checkpoint.status not in {"running", "interrupted"} or request.model.model_name != "gpt-4.1"
            or checkpoint.data.get("execution_strategy") != "direct"):
        return False
    raw: object = checkpoint.data.get("effects")
    effects = cast(list[object], raw) if isinstance(raw, list) else []
    return (len(effects) == 1 and isinstance(effects[0], dict)
            and cast(dict[str, object], effects[0]).get("tool_name") == "task_get")


def _historical_read_tool(
    request: AgentRunRequest,
) -> Literal["task_get", "task_get_pair", "task_get_sequence", "file_read", "file_read_page"] | None:
    checkpoint = request.resume_checkpoint
    if _historical_v4_task_read_candidate(request):
        # A v4 Task read cannot be sent again when either receipt is missing,
        # including on earlier native runtimes which only know v5.
        return "task_get"
    if historical_task_read_checkpoint(checkpoint) and runtime_binary(RuntimeFeature.LEGACY_TASK_READ_COMPLETION):
        return "task_get"
    if request.model.model_name == "mistral-small-2503" and historical_task_read_pair_checkpoint(checkpoint):
        # A known historical pair must never dispatch again while its terminal
        # exchange is unavailable, including on an older native binary.
        return "task_get_sequence" if historical_sequential_task_read_checkpoint(checkpoint) else "task_get_pair"
    if (historical_document_read_checkpoint(checkpoint)
            and runtime_binary(RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_COMPLETION)):
        return "file_read"
    if (historical_document_read_checkpoint(checkpoint, page=True)
            and runtime_binary(RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION)):
        return "file_read_page"
    return None


async def complete_legacy_task(request: AgentRunRequest) -> ExecutionResult | None:
    origin = _origin(request)
    responses = _detached_text_candidate(request)
    prior_pair = _task_text_history_scope(request) and _detached_text_candidate(request, chat=True, prior_pair=True)
    mistral = (not responses and origin is not None and (prior_pair or _detached_text_candidate(request, chat=True))
               and await has_detached_mistral_task_call(origin))
    history = _task_text_history(request) if mistral and prior_pair else None
    if mistral and prior_pair and history is None:
        raise HarnessCheckpointError("The original internal Task exchange cannot be verified without its Task text history.")
    result = await _complete_legacy_task(request, origin, detached_text=responses or mistral, task_text_history=history)
    if result is None and mistral:
        # A known historical Mistral call may have been submitted even if its
        # proof is incomplete. Never enter the old SDK to produce a replacement.
        raise HarnessCheckpointError("The original internal Task exchange cannot be verified without its retained Mistral receipt.")
    return result


async def _complete_legacy_task(
    request: AgentRunRequest, origin: EmbeddedTaskInference | None, *, detached_text: bool,
    task_text_history: LegacyTaskTextHistory | None,
) -> ExecutionResult | None:
    previous, save = request.resume_checkpoint, request.save_checkpoint
    history_kind = _historical_read_tool(request)
    document_page = history_kind == "file_read_page"
    sequential = history_kind == "task_get_sequence"
    read_pair = history_kind in {"task_get_pair", "task_get_sequence"}
    read_tool = "file_read" if document_page else "task_get" if read_pair else history_kind
    task_read = read_tool is not None
    expected_tools = [read_tool] * (2 if read_pair else 1)
    if (previous is None or origin is None or save is None
            or previous.runtime_run_id != str(request.run_id) or previous.status not in {"running", "interrupted"}
            or previous.data.get("resume_safe") is not True or previous.data.get("amendment_resume") is True
            or request.task_data.get("reasoning_recovery_requested")):
        return None
    if not (task_read or detached_text) and (previous.data.get("message_history") != [] or previous.data.get("effects") != []):
        return None
    partial = previous.result
    earlier_thinking = "" if partial is None else "".join(
        message.content for message in partial.messages if message.type == "tool" and message.tool_name == "thinking"
    )
    partial_tools = [] if partial is None else [
        tool for tool in partial.tools_used if not (read_tool == "task_get" and not read_pair and tool == "thinking")
    ]
    if partial is not None and (
        not partial.success or partial.disposition != "completed"
        or (partial_tools and (not task_read or partial_tools != expected_tools))
        or partial.structured_output is not None or any(
            message.type != "text" and (
                not task_read or message.type != "tool"
                or (message.tool_name != read_tool
                    and not (read_tool == "task_get" and not read_pair and message.tool_name == "thinking"))
            )
            for message in partial.messages
        )
    ):
        return None
    uris = _document_png_uris(request)
    if task_read and (uris or request.attachments or request.conversation_history
                      or any(key in request.task_data for key in ("resource_uris", "attachments", "file_ids"))):
        return None
    if detached_text and (uris or request.attachments or (request.conversation_history and task_text_history is None)
                          or any(request.task_data.get(key) for key in ("resource_uris", "attachments", "file_ids"))):
        return None
    await release_db_transaction()
    exchange = await read_legacy_task_completion(
        origin, document_png=bool(uris), document_png_group=len(uris) > 1,
        task_read=task_read, document_task_read=read_tool == "file_read", document_page_task_read=document_page,
        detached_text=detached_text,
        task_text_history=task_text_history,
        sequential_task_reads=sequential,
    )
    if exchange is None:
        return None
    result = ExecutionResult.model_validate(exchange.result.model_dump())
    answer = strip_leading_message_metadata(result.result)
    if not answer.strip() or any(message.type != "text" for message in result.messages):
        return None
    if partial is not None and not result.result.startswith(partial.result):
        return None
    result.reconcile_terminal_text(answer)
    source: dict[str, object] = {
        "schema_version": "galaris.legacy-task-completion/v1",
        "inference_id": str(exchange.inference_id),
        "inference_attempt_id": str(exchange.inference_attempt_id),
        "source_attempt_id": str(exchange.source_attempt_id),
        "call_id": str(exchange.call_id),
        "provider_response_id": exchange.provider_response_id,
    }
    attachment = exchange.attachment
    if uris and attachment is None:
        return None
    if detached_text:
        if attachment is not None or exchange.task_read is not None:
            return None
        source["detached_text"] = True
        if task_text_history is not None:
            source["task_text_history_sha256"] = _text_history_fingerprint(task_text_history)
    if read_tool is not None:
        read = exchange.task_read
        if read is None or attachment is not None:
            return None
        trace = [] if partial is None else [
            message for message in partial.messages if message.type == "tool" and message.tool_name == read_tool
        ]
        excluded = {"first_usage", "first_cost", "first_thinking_sha256"}
        if isinstance(read, tuple):
            if not read_pair:
                return None
            first, second = read
            if ((not sequential and (first.first_usage != second.first_usage or first.first_cost != second.first_cost))
                    or first.first_thinking_sha256 is not None or second.first_thinking_sha256 is not None
                    or [message.tool_call_external_id for message in trace]
                        != [first.tool_call_id, second.tool_call_id][:len(trace)]):
                return None
            # Keep the existing key. Older hosts refuse this list instead of
            # treating a settled checkpoint as a receipt-free result.
            paired_receipt = [item.model_dump(mode="json", exclude=excluded) for item in read]
            await _require_read_access(origin, paired_receipt, sequential=sequential)
            source["task_read"] = paired_receipt
            if sequential:
                source["sequential_task_reads"] = True
                result.cost += first.first_cost + second.first_cost
                result.usage = first.first_usage.merged(second.first_usage).merged(result.usage)
            else:
                result.cost += first.first_cost
                result.usage = first.first_usage.merged(result.usage)
            result.usage.tool_calls = 2
            result.tools_used = [read_tool, read_tool]
        else:
            if read_pair:
                return None
            if (partial is not None and (
                "thinking" in partial.tools_used
                or any(message.type == "tool" and message.tool_name == "thinking" for message in partial.messages)
            ) and (not earlier_thinking or sha256(earlier_thinking.encode()).hexdigest() != read.first_thinking_sha256)):
                return None
            single = read.model_dump(mode="json", exclude=excluded, exclude_none=True)
            if single.get("tool_name", "task_get") != read_tool or document_page != ("document_page" in single):
                return None
            await _require_read_access(origin, single)
            source["task_read"] = single
            result.cost += read.first_cost
            result.usage = read.first_usage.merged(result.usage)
            result.usage.tool_calls = 1
            result.tools_used = [read_tool]
        result.messages[:0] = [message.model_copy(deep=True) for message in trace]
    # Keep wire/protocol internals in their original journal, not the user result.
    result.metadata = {"llm_call_id": str(exchange.call_id), "inference_backend": "rust_legacy_recovery"}
    # An expiry while reading the retained bytes cannot publish a stale result.
    await origin.authorize()
    if attachment is not None:
        receipt: object = (
            [item.model_dump(mode="json", exclude_none=True) for item in attachment] if isinstance(attachment, tuple)
            else attachment.model_dump(mode="json", exclude_none=True)
        )
        await _require_image_access(request, receipt)
        source["attachment"] = receipt
    await save(replace(previous, status="completed", result=result, data={
        **previous.data, "legacy_completed_exchange": source,
    }))
    return result
