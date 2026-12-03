"""Finish one read-only historical Task continuation from its durable provider exchange."""

from dataclasses import replace
from typing import Literal, cast
from uuid import UUID

from pydantic import BaseModel, ConfigDict, Field, JsonValue, ValidationError

from app.agent import HarnessCheckpointError, strip_leading_message_metadata
from app.agent.contracts import AgentRunRequest, ExecutionResult
from app.file_share import ResourceContext, accessible_resource_info
from app.llm.facade import EmbeddedTaskInference, read_legacy_task_completion
from app.services.facade import can_release_legacy_document_read, can_release_legacy_task_get
from core.database import release_db_transaction
from core.native_runtime import RuntimeFeature, runtime_binary

from .checkpoint import historical_document_read_checkpoint, historical_task_read_checkpoint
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


async def _require_read_access(origin: EmbeddedTaskInference, raw: object) -> None:
    try:
        has_document = isinstance(raw, dict) and cast(dict[str, object], raw).get("tool_name") == "file_read"
        receipt = (_DocumentReadReceipt.model_validate(raw) if has_document else _TaskReadReceipt.model_validate(raw))
    except ValidationError:
        raise HarnessCheckpointError("The recovered historical Task read receipt is invalid.") from None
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
    if not {"attachment", "task_read"} & source.keys():
        return
    origin = _origin(request)
    if origin is None:
        raise HarnessCheckpointError("The recovered internal Task source receipt is invalid.")
    if "task_read" in source:
        if "attachment" in source:
            raise HarnessCheckpointError("The recovered internal Task source receipt is invalid.")
        await _require_read_access(origin, source["task_read"])
        return
    await origin.authorize()
    await _require_image_access(request, source["attachment"])


def historical_read_recovery_required(request: AgentRunRequest) -> bool:
    return _historical_read_tool(request) is not None


def _historical_read_tool(request: AgentRunRequest) -> Literal["task_get", "file_read", "file_read_page"] | None:
    checkpoint = request.resume_checkpoint
    if historical_task_read_checkpoint(checkpoint) and runtime_binary(RuntimeFeature.LEGACY_TASK_READ_COMPLETION):
        return "task_get"
    if (historical_document_read_checkpoint(checkpoint)
            and runtime_binary(RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_COMPLETION)):
        return "file_read"
    if (historical_document_read_checkpoint(checkpoint, page=True)
            and runtime_binary(RuntimeFeature.LEGACY_DOCUMENT_TASK_READ_PAGE_COMPLETION)):
        return "file_read_page"
    return None


async def complete_legacy_task(request: AgentRunRequest) -> ExecutionResult | None:
    previous, origin, save = request.resume_checkpoint, _origin(request), request.save_checkpoint
    history_kind = _historical_read_tool(request)
    document_page = history_kind == "file_read_page"
    read_tool = "file_read" if document_page else history_kind
    task_read = read_tool is not None
    if (previous is None or origin is None or save is None
            or previous.runtime_run_id != str(request.run_id) or previous.status not in {"running", "interrupted"}
            or previous.data.get("resume_safe") is not True or previous.data.get("amendment_resume") is True
            or request.task_data.get("reasoning_recovery_requested")):
        return None
    if not task_read and (previous.data.get("message_history") != [] or previous.data.get("effects") != []):
        return None
    partial = previous.result
    if partial is not None and (
        not partial.success or partial.disposition != "completed"
        or (partial.tools_used and (not task_read or partial.tools_used != [read_tool]))
        or partial.structured_output is not None or any(
            message.type != "text" and (not task_read or message.type != "tool" or message.tool_name != read_tool)
            for message in partial.messages
        )
    ):
        return None
    uris = _document_png_uris(request)
    if task_read and (uris or request.attachments or request.conversation_history
                      or any(key in request.task_data for key in ("resource_uris", "attachments", "file_ids"))):
        return None
    await release_db_transaction()
    exchange = await read_legacy_task_completion(
        origin, document_png=bool(uris), document_png_group=len(uris) > 1,
        task_read=task_read, document_task_read=read_tool == "file_read", document_page_task_read=document_page,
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
    if read_tool is not None:
        read = exchange.task_read
        if read is None or attachment is not None:
            return None
        receipt = read.model_dump(mode="json", exclude={"first_usage", "first_cost"}, exclude_none=True)
        if receipt.get("tool_name", "task_get") != read_tool or document_page != ("document_page" in receipt):
            return None
        await _require_read_access(origin, receipt)
        source["task_read"] = receipt
        result.cost += read.first_cost
        result.usage = read.first_usage.merged(result.usage)
        result.usage.tool_calls = 1
        result.tools_used = [read_tool]
        if partial is not None:
            result.messages[:0] = [message.model_copy(deep=True) for message in partial.messages if message.type == "tool"]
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
