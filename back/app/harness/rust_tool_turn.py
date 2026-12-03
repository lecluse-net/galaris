"""Durable MCP adapter shared by Chat and Deep in the Rust harness."""

import json
from asyncio import Lock, to_thread
from collections.abc import Awaitable, Callable, Sequence
from contextlib import nullcontext
from dataclasses import dataclass
from functools import partial
from hashlib import sha256
from pathlib import Path
from typing import Literal, cast
from uuid import UUID, uuid4

from fastmcp.client.client import CallToolResult
from pydantic import BaseModel, ConfigDict, Field, JsonValue, TypeAdapter

from app.agent import ConversationReplyFilter, conversation_reply_text, message_history_role, message_history_text
from app.agent import HarnessCheckpointError
from app.agent.contracts import (
    AIMessage, AIResult, AgentRunCheckpoint, AgentRunRequest, CheckpointAssessment, ExecutionResult,
    ResolvedModel, TaskMessage, ToolEffectPolicy,
)
from app.conversation import (
    ConversationExecutionError, ConversationOutcome, ConversationSuperseded, ConversationSuspended,
    ConversationTurn, run_preparation,
)
from app.file_share import ResourceDescriptor
from app.llm import LLM, LLMCallPurpose, ReasoningEffort, llm_service
from app.llm.contracts import ProtocolInferenceRequest, RoundAttachmentManifest
from app.llm.facade import (
    ChatLoopProfile, EmbeddedDeepInference, EmbeddedRoundInference, PortableResponsesProfile, chat_loop_profile,
    negotiate_native_inference, portable_responses_profile, receive_reply_projection,
    relay_native_turn, rust_openai_stateless, rust_text_chat_turn_protocol, rust_text_chat_uses_gateway, rust_turn_protocol,
    rust_voice_turn_protocol, rust_voice_uses_chat_gateway, rust_voice_uses_portable_responses,
)
from app.services.contracts import ToolExecutionContext, ToolPermissionRejectedError, tool_execution
from app.services.facade import AuthorizationClosed, AuthorizationRequired, authorization_status, read_committed_conversation_authorization
from core import settings
from core.database import get_db_session, release_db_transaction
from core.native_runtime import NativeProcess, RuntimeFeature, native_process, runtime_binary, runtime_supports
from core.util import as_dict

from .checkpoint import HarnessRunCheckpoint
from .conversation_protocol import ADMITTED_TURN_BOUNDARY, CONVERSATION_TURN_BOUNDARY
from .mcp_toolset import ExecutionEvidenceClient, MountedMcpTools, build_mounted_mcp_client, textual_mcp_result
from .native_checkpoint_policy import assess_native_checkpoint
from .rust_effect_wire import ToolEffectExchange
from .rust_chat_attachments import (
    build_round_attachment_manifest, chat_history_slots, immutable_document_attachment_manifest,
    local_chat_png_attachments_are_eligible,
)
from .rust_loop_replay import LoopReplay, tool_call
from .rust_profile import (
    VOICE_PRIMARY_INACTIVE, FallbackTarget, FailedOpening, Opened, ProfiledSlot, relay_profiled_turn, select_fallback,
)
from .rust_skills import (
    LOAD_SKILL, SKILL_POLICIES, SKILL_TOOLS, NativeSkill, authorize_active_skills, native_skills, settle_skill,
    skill_manifest,
)
from .tool_results import compact_tool_return, reported_tool_failure


_KEY = "rust_tool_turn"
_DEEP_KEY = "rust_deep_turn"
_BODY = TypeAdapter(dict[str, JsonValue])
_MAX_RECEIPT_BYTES = 2 * 1024 * 1024
_PROCESS_LAUNCH = "process_start_conversation"
_DESKTOP_CAPTURE = "chat_screenshot"
_VERSIONED_EDITOR_WRITES = {"file_edit": "edit", "file_write": "write", "file_append": "append"}
_EDITOR_WRITES = {*_VERSIONED_EDITOR_WRITES, "file_create", "file_rename", "file_copy", "file_move"}
_PROCESS_EDITOR_UPDATE = {"process_history", "process_validate", "process_update"}
_PROCESS_EDITOR_RESTORE = {"process_history", "process_restore"}
_PROCESS_EDITOR_REVISION_WRITES = {"process_update", "process_restore"}
_PROCESS_EDITOR_UNQUALIFIED = {*_EDITOR_WRITES, "process_create", "process_archive", "process_share"}
_PRODUCTION_SONNET = ("anthropic-api", "claude-sonnet-4-6")
_PRODUCTION_READ_CHAT_MODELS = {("mistral", "mistral-small-latest"), _PRODUCTION_SONNET}


class _DocumentEditorScope(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    document_id: UUID
    display_digest: str

    @property
    def uri(self) -> str:
        return f"document://{self.document_id}"


class _ProcessEditorScope(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    code: str
    revision: int
    display_digest: str


def _process_editor_scope(turn: ConversationTurn) -> _ProcessEditorScope | None:
    if (turn.editor_tool_surface == "process" and turn.process_editor_code
            and turn.process_editor_revision is not None and turn.origin == "text"
            and turn.messaging_context.get("platform") == "internal"):
        return _ProcessEditorScope(code=turn.process_editor_code, revision=turn.process_editor_revision,
                                   display_digest=sha256(turn.display_context.encode()).hexdigest())
    return None


def _document_editor_scope(turn: ConversationTurn) -> _DocumentEditorScope | None:
    if (turn.editor_tool_surface == "document" and turn.document_editor_id is not None
            and turn.origin == "text" and turn.messaging_context.get("platform") == "internal"):
        return _DocumentEditorScope(document_id=turn.document_editor_id,
                                    display_digest=sha256(turn.display_context.encode()).hexdigest())
    return None


@dataclass(frozen=True)
class _EditorRevisionReplay:
    revision: int
    head: int


@dataclass(frozen=True)
class _EditorRenameReplay:
    lock_version: int
    title: str


@dataclass(frozen=True)
class _ProcessHistoryReplay:
    code: str
    revision: int
    head: int


type _EditorReadReplay = _EditorRevisionReplay | _EditorRenameReplay | _ProcessHistoryReplay


def has_rust_tool_checkpoint(turn: ConversationTurn) -> bool:
    return turn.resume_checkpoint is not None and _KEY in turn.resume_checkpoint.data


def has_production_local_chat_checkpoint(turn: ConversationTurn) -> bool:
    raw = turn.resume_checkpoint.data.get(_KEY) if turn.resume_checkpoint is not None else None
    return as_dict(raw).get("production_local") is True


def _ordinary_internal_text(turn: ConversationTurn) -> bool:
    return (turn.origin == "text" and turn.messaging_context.get("platform") == "internal"
            and turn.driver_code == "internal" and not turn.force_response and not turn.sender_is_ai
            and not turn.omitted_input_count and not turn.display_context
            and turn.editor_tool_surface is None and turn.desktop_screen_session is None)


def _groq_waiting_process_followup(turn: ConversationTurn, llm: LLM) -> bool:
    requester = turn.messaging_context.get("requester_user_id")
    if (llm.provider.catalog_code != "groq" or not llm.provider.is_active or llm.llm_name != "openai/gpt-oss-20b"
            or not isinstance(requester, int) or requester <= 0 or not turn.messaging_context.get("participant_id")
            or len(turn.pending_interactions) != 1 or len(turn.messages) != 1
            or any(turn.messages[0].get(key) for key in ("files", "file_ids", "attachments"))):
        return False
    [item] = turn.pending_interactions
    workflow = item.get("reference")
    raw = item.get("process_data")
    if (item.get("kind") != "process_input_preparation" or not isinstance(workflow, str) or not workflow
            or not isinstance(raw, str) or len(raw) > 16_000):
        return False
    # This view is produced by pending_process_preparations after checking the
    # room, participant, launcher and live run. It is context, not permission to
    # launch: the mounted Process tools still verify the current contribution.
    try:
        dossier = as_dict(json.loads(raw))
        identity = dossier.get("run_id")
        return (dossier.get("workflow_id") == workflow and dossier.get("run_status") == "waiting"
                and "start_event_id" not in dossier and isinstance(identity, str) and str(UUID(identity)) == identity)
    except ValueError:
        return False


def legacy_local_chat_candidate(turn: ConversationTurn, llm: LLM) -> bool:
    """Only enlarge the qualified, fresh production text path, never a legacy attempt."""
    return (not settings.is_dev and turn.attempt == 1 and turn.resume_checkpoint is None
            and _ordinary_internal_text(turn)
            and (not turn.pending_interactions or _groq_waiting_process_followup(turn, llm))
            and (binary := runtime_binary(RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS)) is not None
            and _production_local_protocol(llm, binary) is not None)


def _production_local_responses_model(llm: LLM, binary: Path) -> bool:
    code = llm.provider.catalog_code
    return (code == "openai-api" and rust_openai_stateless(llm)) or (
        code == "groq" and rust_text_chat_turn_protocol(llm, binary) == "responses"
        and portable_responses_profile(llm, None) is not None
    )


def _production_local_protocol(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    if _production_local_responses_model(llm, binary):
        return "responses"
    provider = llm.provider
    if ((provider.catalog_code, llm.llm_name) not in _PRODUCTION_READ_CHAT_MODELS
            or llm.resource_type != "model" or llm.is_subscription or not provider.is_active
            or provider.user_id is not None or provider.oauth_credentials is not None
            or rust_text_chat_turn_protocol(llm, binary) != "chat" or rust_text_chat_uses_gateway(llm, binary)):
        return None
    # Never revive the old tool settlement or prose projection on a partially
    # capable binary. Every accepted read must have a recoverable native slot.
    if not all(runtime_supports(binary, feature) for feature in (
            RuntimeFeature.PROFILED_CHAT_LOOP, RuntimeFeature.HARNESS_LOOP_REPLAY, RuntimeFeature.INFERENCE_RECOVERY,
            RuntimeFeature.CONVERSATION_EFFECT_CONTROL, RuntimeFeature.CONVERSATION_REPLY_PROJECTION)):
        return None
    return "chat"


def interrupted_chat_effects(turn: ConversationTurn) -> list[dict[str, JsonValue]]:
    """Keep the old tool receipts, never its drafts, provider state or pending calls."""
    previous = turn.resume_checkpoint
    if previous is None or previous.status not in {"running", "interrupted", "waiting_for_authorization"}:
        raise HarnessCheckpointError("The stopped Chat draft has no safe native tool journal.")
    try:
        journal = _Journal.model_validate(previous.data.get(_KEY))
    except ValueError:
        raise HarnessCheckpointError("The stopped Chat draft has an invalid native tool journal.") from None
    origin = journal.origin
    if (previous.driver_code != turn.driver_code or previous.runtime_run_id != str(turn.round_id)
            or not isinstance(origin, EmbeddedRoundInference) or origin.audio
            or origin.round_id != turn.round_id or origin.run_id != turn.round_id or origin.agent_id != turn.agent_id
            or origin.driver_code != turn.driver_code or journal.objective != (turn.source_request or turn.objective)
            or journal.document_editor != _document_editor_scope(turn)
            or journal.process_editor != _process_editor_scope(turn)
            or previous.data.get("version") != 5 or previous.data.get("resume_safe") is not True
            or not journal.is_consistent()):
        raise HarnessCheckpointError("The stopped Chat draft does not match the admitted round.")
    effects = [_BODY.validate_python(receipt.evidence()) for receipt in journal.receipts()]
    if effects != previous.data.get("effects"):
        raise HarnessCheckpointError("The stopped Chat draft does not match its saved tool receipts.")
    return effects


class _Call(BaseModel):
    model_config = ConfigDict(frozen=True, extra="forbid")

    call_id: str = Field(min_length=1, max_length=128)
    name: str = Field(min_length=1)
    arguments: dict[str, JsonValue]


class _Receipt(BaseModel):
    call: _Call
    operation_id: UUID
    policy: ToolEffectPolicy
    status: Literal["started", "waiting_for_authorization", "completed"] = "started"
    content: str | None = None
    success: bool = False
    authorization_id: UUID | None = None
    continuation: str | None = None

    def evidence(self) -> dict[str, object]:
        rejected = self.status == "completed" and not self.success
        value: dict[str, object] = {
            "id": str(self.operation_id), "operation_id": str(self.operation_id),
            "status": "failed" if rejected else self.status, "effect_policy": self.policy, "tool_call_id": self.call.call_id,
            "tool_name": self.call.name, "arguments": self.call.arguments,
        }
        if rejected:
            value["outcome"] = "rejected"
        if self.content is not None:
            value.update(result=json.loads(self.content))
        if self.status == "waiting_for_authorization":
            value.update(authorization_request_id=str(self.authorization_id), outcome="rejected")
        return value


class _Inference(ProfiledSlot):
    receipts: list[_Receipt] = Field(default_factory=list[_Receipt])


class _Journal(BaseModel):
    origin: EmbeddedRoundInference | EmbeddedDeepInference
    protocol: Literal["chat", "responses"]
    rust_transport: bool = True
    model_name: str
    provider_id: int
    provider_url: str
    objective: str
    prompt: str
    instructions: str
    history: list[dict[str, JsonValue]]
    tools: list[dict[str, JsonValue]]
    policies: dict[str, ToolEffectPolicy]
    external_reads: dict[str, str] = Field(default_factory=dict[str, str])
    production_chat_ask: bool = False
    skills: list[NativeSkill] | None = None
    process_evidence: bool = False
    fallback: FallbackTarget | None = None
    openai_responses: bool = False
    responses_profile: PortableResponsesProfile | None = None
    chat_profile: ChatLoopProfile | None = None
    round_attachments: RoundAttachmentManifest | None = None
    desktop_screen_session: UUID | None = None
    document_editor: _DocumentEditorScope | None = None
    process_editor: _ProcessEditorScope | None = None
    production_local: bool = False
    tool_limit: int
    context_metadata: dict[str, JsonValue]
    preparation_cost: float
    preparation_time: float
    entries: list[_Inference] = Field(default_factory=list[_Inference])

    def receipts(self) -> list[_Receipt]:
        return [receipt for entry in self.entries for receipt in entry.receipts]

    @property
    def voice_gateway_fallback(self) -> bool:
        return (self.fallback is not None and isinstance(self.origin, EmbeddedRoundInference)
                and self.origin.audio and not self.rust_transport)

    @property
    def voice_portable_fallback(self) -> bool:
        return (self.fallback is not None and isinstance(self.origin, EmbeddedRoundInference)
                and self.origin.audio and self.responses_profile is not None)

    def production_profile_is_consistent(self) -> bool:
        if self.protocol == "chat":
            names = {name for tool in self.tools if isinstance((name := tool.get("name")), str)}
            connected_read = (self.production_chat_ask and self.model_name == _PRODUCTION_SONNET[1]
                              and self.origin.reasoning_effort == "none" and len(self.external_reads) == 1
                              and names == self.external_reads.keys())
            return (any(self.model_name == name for _, name in _PRODUCTION_READ_CHAT_MODELS)
                    and self.origin.reasoning_effort in {None, "none"}
                    and self.chat_profile is not None and not self.openai_responses and self.responses_profile is None
                    and self.round_attachments is None
                    and ((not self.external_reads and not self.production_chat_ask) or connected_read)
                    and not self.skills and not self.process_evidence and bool(self.policies)
                    and names == self.policies.keys() and len(self.tools) == len(names)
                    and all(policy == "read" for policy in self.policies.values()))
        return (self.openai_responses and self.responses_profile is None and (
            self.round_attachments is None or immutable_document_attachment_manifest(self.round_attachments)
        )) or (not self.openai_responses and self.responses_profile is not None and self.round_attachments is None)

    def is_consistent(self) -> bool:
        receipts = self.receipts()
        pending = [receipt for receipt in receipts if receipt.status == "waiting_for_authorization"]
        previous_ids = {entry.id for entry in self.entries}
        switched: str | None = None
        voice_cross = self.fallback is not None and self.fallback.voice_cross_protocol
        for index, entry in enumerate(self.entries):
            if entry.failed_primary_id is not None:
                if self.fallback is None or switched is not None or entry.failed_primary_id in previous_ids or not entry.fallback_reason:
                    return False
                if (voice_cross or self.voice_gateway_fallback or self.voice_portable_fallback) and (
                        index != 0 or entry.primary_spent or entry.fallback_reason != VOICE_PRIMARY_INACTIVE):
                    return False
                switched = entry.fallback_reason
            elif entry.primary_spent or entry.fallback_reason != switched:
                return False
        return (
            self.origin.request_limit is not None
            and (not self.production_local or (
                isinstance(self.origin, EmbeddedRoundInference) and not self.origin.audio
                and self.origin.driver_code == "internal"
                and self.rust_transport and self.fallback is None
                and (not self.external_reads or self.production_chat_ask)
                and self.production_profile_is_consistent()
                and self.desktop_screen_session is None and self.document_editor is None and self.process_editor is None
            ))
            and (not self.production_chat_ask or (self.production_local and (self.openai_responses or self.protocol == "chat")
                 and len(self.external_reads) == 1 and self.round_attachments is None))
            and (not voice_cross or (
                isinstance(self.origin, EmbeddedRoundInference) and self.origin.audio and self.protocol == "chat"
                and self.fallback is not None and self.fallback.protocol == "responses" and self.fallback.openai_responses
                and self.round_attachments is None and self.rust_transport
            ))
            and (not self.voice_portable_fallback or (
                self.protocol == "responses" and self.rust_transport and not self.openai_responses
                and self.fallback is not None and self.fallback.protocol == "responses"
                and self.fallback.rust_transport and self.fallback.openai_responses and self.fallback.responses_profile is None
                and not self.fallback.voice_cross_protocol and self.round_attachments is None
            ))
            and (self.rust_transport or (
                isinstance(self.origin, EmbeddedRoundInference)
                and self.protocol == "chat" and self.round_attachments is None
                and (not self.voice_gateway_fallback or (
                    self.fallback is not None and self.fallback.protocol == "chat" and self.fallback.rust_transport
                    and not self.fallback.openai_responses and self.fallback.responses_profile is None
                ))
            ))
            and (self.round_attachments is None or (
                isinstance(self.origin, EmbeddedRoundInference) and not self.origin.audio
                and self.round_attachments.history_size == len(self.history)
                and all(group.prompt_offset is None or group.prompt_offset <= len(self.prompt)
                        for group in self.round_attachments.groups)
            ))
            and ((self.desktop_screen_session is None and self.document_editor is None and self.process_editor is None) or (
                isinstance(self.origin, EmbeddedRoundInference) and not self.origin.audio
            ))
            and len({entry.id for entry in self.entries}) == len(self.entries) <= self.origin.request_limit
            and len({receipt.call.call_id for receipt in receipts}) == len(receipts) <= self.tool_limit
            and len({receipt.operation_id for receipt in receipts}) == len(receipts)
            and (not pending or (len(pending) == 1 and pending[0] is receipts[-1] and pending[0].authorization_id is not None))
            and all(self.policies.get(receipt.call.name) == receipt.policy for receipt in receipts)
            and all(self.policies.get(name) == "read" for name in self.external_reads)
            and (not self.process_evidence or self.policies.get(_PROCESS_LAUNCH) not in {None, "read"})
            and all(receipt.status != "started" or receipt.policy == "read" for receipt in receipts)
            and all((receipt.status == "completed") == (receipt.content is not None) for receipt in receipts)
        )


class _AwaitingApproval(Exception):
    def __init__(self, request_id: UUID) -> None:
        self.request_id = request_id


@dataclass(frozen=True)
class _RunControl:
    origin: EmbeddedRoundInference | EmbeddedDeepInference
    driver_code: str
    save: Callable[[AgentRunCheckpoint], Awaitable[None]]
    reserve: Callable[[int], Awaitable[bool]]
    publish_progress: Callable[[AIMessage], Awaitable[None]] | None = None
    turn: ConversationTurn | None = None
    checkpoint: HarnessRunCheckpoint | None = None
    tool_lock: Lock | None = None

    async def current(self) -> None:
        if self.turn is not None:
            await _check_current(self.turn)
        await self.origin.authorize()
        await release_db_transaction()


async def _check_current(turn: ConversationTurn) -> None:
    if turn.should_suspend is not None and turn.should_suspend():
        raise ConversationSuspended
    if turn.should_interrupt is not None and await turn.should_interrupt():
        raise ConversationSuperseded


@dataclass(frozen=True)
class _Invocation:
    content: str
    success: bool
    rejected: bool


async def _call_tool(
    catalog: MountedMcpTools, receipt: _Receipt, *, round_fence: bool, verify_read: bool = False,
) -> _Invocation:
    call = receipt.call
    binding = catalog.external_reads.get(call.name)
    execution = ToolExecutionContext(
        uuid4() if verify_read else receipt.operation_id, call.name,
        authorization_continuation=None if verify_read else receipt.continuation,
        require_read_only=receipt.policy == "read", enabled_native_read=verify_read,
        conversation_effect_fence=round_fence,
        external_read_binding=binding, external_read_replay=verify_read and binding is not None,
    )
    async with catalog.client:
        with tool_execution(execution):
            raw = cast(CallToolResult, await catalog.client.call_tool(call.name, call.arguments))
    payload = textual_mcp_result(raw)
    success = not raw.is_error and reported_tool_failure(payload) is None
    content = json.dumps(payload, ensure_ascii=False, sort_keys=True)
    if len(content.encode()) > _MAX_RECEIPT_BYTES:
        if receipt.policy != "read":
            raise RuntimeError("The native action returned an oversized receipt.")
        return _Invocation('{"status":"error","error":"Read a smaller page."}', False, True)
    return _Invocation(content, success, execution.outcome == "rejected")


async def _invoke_tool(
    catalog: MountedMcpTools, receipt: _Receipt, *, round_fence: bool, verify_read: bool = False,
) -> tuple[str, bool]:
    result = await _call_tool(catalog, receipt, round_fence=round_fence, verify_read=verify_read)
    if not result.success and receipt.policy != "read" and not result.rejected:
        raise RuntimeError("The outcome of a conversation tool needs reconciliation.")
    return result.content, result.success


async def _verify_saved_read(catalog: MountedMcpTools, receipt: _Receipt, *, round_fence: bool) -> None:
    # A change in the underlying resource or ACL must not replay old data.
    checked, success = await _invoke_tool(catalog, receipt, round_fence=round_fence, verify_read=True)
    if not success or checked != receipt.content:
        raise PermissionError("The saved conversation read changed during recovery.")


def _historical_editor_reads(journal: _Journal) -> dict[UUID, _EditorReadReplay]:
    """Use a prior revision only when this journal contains its closed write chain."""
    if journal.process_editor is not None:
        return _historical_process_reads(journal.receipts())
    if journal.document_editor is None:
        return {}
    uri = journal.document_editor.uri
    receipts = [receipt for receipt in journal.receipts()
                if receipt.status == "completed" and receipt.success and receipt.content is not None]
    reads: dict[UUID, _EditorReadReplay] = {}
    for index, read in enumerate(receipts):
        if (read.call.name not in {"file_read", "file_info"} or read.call.arguments.get("uri") != uri
                or read.call.arguments.get("revision") is not None):
            continue
        assert read.content is not None
        data = _BODY.validate_json(read.content)
        revision = data.get("revision")
        if type(revision) is not int or data.get("uri") != uri:
            continue
        tail = receipts[index + 1:]
        if read.call.name == "file_info":
            if rename := _editor_rename_chain(uri, revision, data.get("lock_version"), tail):
                reads[read.operation_id] = rename
            continue
        head = revision
        for write in tail:
            operation = _VERSIONED_EDITOR_WRITES.get(write.call.name)
            if operation is None or write.call.arguments.get("uri") != uri:
                continue
            assert write.content is not None
            outcome = _BODY.validate_json(write.content)
            if (write.call.arguments.get("expected_revision") != head or outcome.get("uri") != uri
                    or outcome.get("operation") != operation or outcome.get("revision") != head + 1):
                break
            head += 1
        else:
            if head != revision:
                reads[read.operation_id] = _EditorRevisionReplay(revision, head)
    return reads


def _historical_process_reads(receipts: Sequence[_Receipt]) -> dict[UUID, _EditorReadReplay]:
    settled = [receipt for receipt in receipts
               if receipt.status == "completed" and receipt.success and receipt.content is not None]
    reads: dict[UUID, _EditorReadReplay] = {}
    for index, read in enumerate(settled):
        code = read.call.arguments.get("process_code")
        if read.call.name != "process_history" or not isinstance(code, str):
            continue
        before: int | None = None
        head: int | None = None
        for update in settled[index + 1:]:
            if update.call.name not in _PROCESS_EDITOR_REVISION_WRITES or update.call.arguments.get("process_code") != code:
                continue
            previous = update.call.arguments.get("expected_revision")
            assert update.content is not None
            outcome = _BODY.validate_json(update.content)
            revision = outcome.get("revision")
            if (type(previous) is not int or type(revision) is not int or outcome.get("code") != code
                    or revision not in {previous, previous + 1} or (head is not None and previous != head)):
                break
            if update.call.name == "process_restore":
                source = update.call.arguments.get("revision")
                if type(source) is not int or not 1 <= source <= previous:
                    break
            before = previous if before is None else before
            head = revision
        else:
            if before is not None and head is not None and before < head:
                reads[read.operation_id] = _ProcessHistoryReplay(code, before, head)
    return reads


async def _verify_process_editor_history(control: _RunControl, catalog: MountedMcpTools, receipt: _Receipt,
                                         proof: _ProcessHistoryReplay) -> None:
    from app.process.facade import process_editor_history_before_update

    # Keep the live MCP tool/connection authority as well as the Process ACL.
    _, allowed = await _invoke_tool(catalog, receipt, round_fence=True, verify_read=True)
    page, limit = receipt.call.arguments.get("page", 1), receipt.call.arguments.get("page_size", 50)
    if not allowed or type(page) is not int or type(limit) is not int:
        raise PermissionError("The historical Process page is no longer authorized.")
    saved = await process_editor_history_before_update(proof.code, control.origin.agent_id, revision=proof.revision,
        head=proof.head, limit=limit, offset=(page - 1) * limit)
    await release_db_transaction()
    if json.dumps(saved, ensure_ascii=False, sort_keys=True) != receipt.content:
        raise PermissionError("The editor's original Process history no longer matches its receipt.")


@dataclass(frozen=True)
class _ProcessClosedSave:
    receipt: _Receipt
    expected: int
    revision: int
    lock_version: int
    result: dict[str, JsonValue]


def _process_closed_save(receipt: _Receipt, code: str) -> _ProcessClosedSave | None:
    assert receipt.content is not None
    expected = receipt.call.arguments.get("expected_revision")
    result = _BODY.validate_json(receipt.content)
    revision, lock_version = result.get("revision"), result.get("lock_version")
    if (type(expected) is not int or type(revision) is not int or type(lock_version) is not int
            or expected < 1 or lock_version < 1 or revision not in {expected, expected + 1}
            or result.get("code") != code or result.get("can_write") is not True):
        return None
    if receipt.call.name == "process_restore":
        source = receipt.call.arguments.get("revision")
        if type(source) is not int or not 1 <= source <= expected:
            return None
    return _ProcessClosedSave(receipt, expected, revision, lock_version, result)


def _process_continues_save(earlier: _ProcessClosedSave, later: _ProcessClosedSave) -> bool:
    if (later.expected != earlier.revision or later.lock_version != earlier.lock_version + 1
            or any(earlier.result.get(key) != later.result.get(key)
                   for key in ("id", "owner", "can_manage", "archived", "description"))):
        return False
    # Restore keeps the current title. Only an exact later update argument can
    # explain a changed title since revision rows do not store title history.
    rename = later.receipt.call.arguments.get("title") if later.receipt.call.name == "process_update" else None
    title = earlier.result.get("title") if rename is None else rename.strip() if isinstance(rename, str) else None
    return isinstance(title, str) and bool(title) and later.result.get("title") == title


def _historical_process_writes(receipts: Sequence[_Receipt]) -> dict[UUID, dict[str, JsonValue]]:
    chains: dict[str, list[_ProcessClosedSave]] = {}
    invalid: set[str] = set()
    for receipt in receipts:
        code = receipt.call.arguments.get("process_code")
        if (receipt.call.name not in _PROCESS_EDITOR_REVISION_WRITES or not isinstance(code, str)
                or receipt.status != "completed" or not receipt.success):
            continue
        save = _process_closed_save(receipt, code)
        chain = chains.setdefault(code, [])
        if save is None or chain and not _process_continues_save(chain[-1], save):
            invalid.add(code)
        else:
            chain.append(save)
    return {entry.receipt.operation_id: chain[-1].result
            for code, chain in chains.items() if code not in invalid for entry in chain[:-1]}


def _editor_rename_chain(uri: str, revision: int, lock_version: JsonValue,
                         receipts: Sequence[_Receipt]) -> _EditorRenameReplay | None:
    if type(lock_version) is not int or lock_version < 1:
        return None
    head = lock_version
    title: str | None = None
    for write in receipts:
        if write.call.arguments.get("uri") != uri or write.call.name not in _EDITOR_WRITES:
            continue
        if write.call.name != "file_rename":
            return None
        assert write.content is not None
        outcome = _BODY.validate_json(write.content)
        next_title = outcome.get("name")
        if (write.call.arguments.get("expected_lock_version") != head or outcome.get("uri") != uri
                or outcome.get("source_uri") != uri or outcome.get("operation") != "rename"
                or outcome.get("revision") != revision or outcome.get("lock_version") != head + 1
                or not isinstance(next_title, str) or not next_title):
            return None
        head, title = head + 1, next_title
    return _EditorRenameReplay(head, title) if title is not None else None


async def _verify_editor_renamed_metadata(catalog: MountedMcpTools, receipt: _Receipt, proof: _EditorRenameReplay,
                                         *, round_fence: bool) -> None:
    checked, success = await _invoke_tool(catalog, receipt, round_fence=round_fence, verify_read=True)
    if not success or receipt.content is None:
        raise PermissionError("The renamed document's metadata is no longer authorized.")
    old, live = _BODY.validate_json(receipt.content), _BODY.validate_json(checked)
    # Rename changes only the title, lock version and modification timestamp.
    # Content identity, ACL/capabilities and all other metadata must still match.
    old.update(name=proof.title, lock_version=proof.lock_version)
    old.pop("modified_at", None)
    live.pop("modified_at", None)
    if old != live:
        raise PermissionError("The renamed document no longer matches the editor's closed receipt.")


async def _editor_file_info(control: _RunControl, uri: str) -> ResourceDescriptor:
    from app.file_share import ResourceContext, resource_info

    turn = control.turn
    if turn is None or _document_editor_scope(turn) is None:
        raise PermissionError("The document editor no longer authorizes this receipt.")
    await control.current()
    try:
        return await resource_info(ResourceContext(turn.agent_id, "internal", language=turn.language,
                                                   conversation_turn=turn), uri)
    except (ValueError, PermissionError, FileNotFoundError):
        raise PermissionError("The editor resource is no longer available for recovery.") from None
    finally:
        await release_db_transaction()


async def _verify_editor_effect(control: _RunControl, receipt: _Receipt) -> None:
    assert receipt.content is not None
    payload = _BODY.validate_json(receipt.content)
    uri = payload.get("uri")
    if not isinstance(uri, str) or not uri or (await _editor_file_info(control, uri)).uri != uri:
        raise PermissionError("The saved editor receipt no longer resolves to its exact resource.")
    await _verify_closed_editor_authorization(control, receipt)


async def _verify_process_editor_saved_revision(
    control: _RunControl, receipt: _Receipt, closed_head: dict[str, JsonValue] | None = None,
) -> None:
    from app.process.facade import process_editor_update_is_current

    await control.current()
    code = receipt.call.arguments.get("process_code")
    if (not isinstance(code, str) or receipt.content is None or not await process_editor_update_is_current(
        code, control.origin.agent_id, _BODY.validate_json(receipt.content), closed_head=closed_head,
    )):
        raise PermissionError("The Process owner could not verify the saved editor revision.")
    await release_db_transaction()
    await _verify_closed_editor_authorization(control, receipt)


async def _verify_closed_editor_authorization(control: _RunControl, receipt: _Receipt) -> None:
    if receipt.authorization_id is not None and await read_committed_conversation_authorization(
        control.origin.agent_id, f"round:{control.origin.run_id}", receipt.authorization_id,
    ) != "completed":
        raise PermissionError("The saved editor receipt has no closed authorization.")


async def _verify_desktop_capture(control: _RunControl, receipt: _Receipt) -> None:
    # Never ask the desktop to capture again when replaying a completed effect.
    # The receipt exposes only the existing private file and must still resolve.
    from app.file_share import ResourceContext, resource_info

    error = "The desktop capture is no longer accessible in this Chat turn."
    turn = control.turn
    if turn is None or turn.desktop_screen_session is None or receipt.content is None:
        raise PermissionError(error)
    await control.current()
    try:
        payload = _BODY.validate_json(receipt.content)
        uri = payload.get("uri")
        if not isinstance(uri, str) or not uri.startswith("file://") or uri != f"file://{UUID(uri[7:])}":
            raise ValueError("Invalid managed file URI.")
        info = await resource_info(ResourceContext(turn.agent_id, "internal", language=turn.language,
                                                   conversation_turn=turn), uri)
        if (info.uri != uri or info.media_type != "image/jpeg" or payload.get("media_type") != info.media_type
                or payload.get("name") != info.name):
            raise ValueError("Invalid capture metadata.")
    except (ValueError, PermissionError, FileNotFoundError):
        raise PermissionError(error) from None
    await release_db_transaction()


async def _settle_legacy(
    control: _RunControl, catalog: MountedMcpTools, receipt: _Receipt,
    *, permit: bool, skills: list[NativeSkill] | None, persist: Callable[..., Awaitable[None]],
) -> None:
    await control.current()
    if skills and receipt.call.name in SKILL_TOOLS and (permit or receipt.status == "completed"):
        settled = receipt.status == "completed"
        receipt.content, receipt.success = await settle_skill(
            control.origin.agent_id, skills, receipt.call.name, receipt.call.arguments,
            saved_content=receipt.content, saved_success=receipt.success,
        )
        receipt.status = "completed"
        if not settled:
            await persist()
        return
    round_fence = control.turn is not None
    if receipt.status == "completed":
        if receipt.policy == "read" and receipt.success:
            await _verify_saved_read(catalog, receipt, round_fence=round_fence)
        return
    if not permit:
        receipt.content = '{"status":"error","error":"The model invented another conversation turn."}'
    elif receipt.status == "waiting_for_authorization":
        assert receipt.authorization_id is not None
        state = await authorization_status(receipt.authorization_id, agent_id=control.origin.agent_id)
        if state == "pending":
            raise _AwaitingApproval(receipt.authorization_id)
        if state == "approved":
            receipt.status = "started"
            await persist()
        else:
            if state in {"executing", "completed", "failed", "outcome_unknown"}:
                raise RuntimeError("The outcome of an authorized conversation tool needs reconciliation.")
            receipt.content = json.dumps({"status": "error", "authorization_status": state})
    if receipt.content is None:
        await control.current()
        try:
            receipt.content, receipt.success = await _invoke_tool(catalog, receipt, round_fence=round_fence)
        except AuthorizationRequired as exc:
            receipt.authorization_id = exc.request_id
            receipt.continuation = exc.continuation
            receipt.status = "waiting_for_authorization"
            await persist(waiting=True)
            raise _AwaitingApproval(exc.request_id) from exc
        except AuthorizationClosed as exc:
            if exc.status in {"executing", "completed", "failed", "outcome_unknown"}:
                raise RuntimeError("The outcome of a conversation tool needs reconciliation.") from exc
            receipt.content = json.dumps({"status": "error", "authorization_status": exc.status})
    receipt.continuation = None
    receipt.status = "completed"
    await persist()


async def _settle_native(
    control: _RunControl, catalog: MountedMcpTools, receipt: _Receipt, process: NativeProcess, *,
    permit: bool | None, skills: list[NativeSkill] | None, persist: Callable[..., Awaitable[None]],
    editor_read: _EditorReadReplay | None = None, production_chat_ask: bool = False,
) -> None:
    await control.current()
    origin, call = control.origin, receipt.call
    exchange = ToolEffectExchange(process, "conversation", call.call_id, receipt.operation_id)
    settled = receipt.status == "completed"
    await exchange.send(
        "open", settled=settled, authorized=receipt.success, waiting=receipt.status == "waiting_for_authorization",
        authorization_id=str(receipt.authorization_id) if receipt.authorization_id is not None else None,
        wait_for_children=False, **({"permit": permit} if permit is not None else {}),
    )
    invocation: _Invocation | None = None
    pending: AuthorizationRequired | None = None
    while True:
        frame = await exchange.next()
        if frame["kind"] == "conversation-tool-observe":
            if frame["fact"] != "authorization" or receipt.authorization_id is None:
                raise HarnessCheckpointError("The Rust conversation requested an invalid approval lookup.")
            await control.current()
            if isinstance(origin, EmbeddedDeepInference):
                context = origin.correlation_ref
            elif origin.audio and control.turn is not None:
                context = f"voice:{control.turn.messaging_context['voice_session_id']}:round:{origin.round_id}"
            else:
                context = f"round:{origin.round_id}"
            state = await read_committed_conversation_authorization(origin.agent_id, context, receipt.authorization_id)
            await exchange.send("fact", state=state)
            continue
        action = frame["action"]
        if action == "invoke":
            if receipt.status == "waiting_for_authorization":
                # If we lose the lease after dispatch, this mutation must not
                # return to an apparently safe approval checkpoint.
                receipt.status = "started"
                await persist()
            await control.current()
            outcome: dict[str, object] = {}
            try:
                invocation = await _call_tool(catalog, receipt, round_fence=control.turn is not None)
                outcome.update(outcome="ready", success=invocation.success, rejected=invocation.rejected, wait_for_children=False)
            except AuthorizationRequired as exc:
                pending = exc
                outcome["outcome"] = "approval_required"
            except AuthorizationClosed as exc:
                outcome.update(outcome="approval_closed", status=exc.status)
            await exchange.send("outcome", **outcome)
            continue
        if action == "wait" and frame["completion"] == "authorization":
            if pending is not None:
                receipt.authorization_id, receipt.continuation = pending.request_id, pending.continuation
                receipt.status = "waiting_for_authorization"
                await persist(waiting=True)
            if receipt.authorization_id is None or receipt.status != "waiting_for_authorization":
                raise HarnessCheckpointError("The Rust conversation did not record its pending approval.")
            raise _AwaitingApproval(receipt.authorization_id)
        if frame["completion"] != "receipt":
            raise HarnessCheckpointError("Invalid Rust conversation tool completion.")
        if action == "verify_read" and settled:
            if production_chat_ask:
                # The remote call consumed a one-use agreement. Revalidate its
                # local receipt and exact live binding, never probe tools/call.
                if receipt.authorization_id is None or not isinstance(origin, EmbeddedRoundInference):
                    raise PermissionError("The saved Chat read has no completed human approval.")
                async with get_db_session():
                    saved = await catalog.client.production_chat_ask_receipt(
                        call.name, call.arguments, catalog.definitions[call.name].input_schema,
                        catalog.external_reads[call.name], origin.round_id, receipt.operation_id, receipt.authorization_id,
                    )
                if saved is None or json.dumps(textual_mcp_result(saved), ensure_ascii=False, sort_keys=True) != receipt.content:
                    raise PermissionError("The saved Chat read no longer matches its completed authorization.")
                return
            if isinstance(editor_read, _ProcessHistoryReplay):
                await _verify_process_editor_history(control, catalog, receipt, editor_read)
                return
            if isinstance(editor_read, _EditorRenameReplay):
                await _verify_editor_renamed_metadata(catalog, receipt, editor_read, round_fence=control.turn is not None)
                return
            if isinstance(editor_read, _EditorRevisionReplay):
                uri = call.arguments["uri"]
                assert isinstance(uri, str)
                if (await _editor_file_info(control, uri)).revision != editor_read.head:
                    raise PermissionError("The document revision no longer matches the editor's closed writes.")
                # Check the immutable revision with the same MCP authority and
                # preserve the original tool arguments in the provider transcript.
                pinned = call.model_copy(update={"arguments": {**call.arguments, "revision": editor_read.revision}})
                receipt = receipt.model_copy(update={"call": pinned})
            await _verify_saved_read(catalog, receipt, round_fence=control.turn is not None)
            return
        if action == "reuse" and settled:
            return
        if action == "skill" and skills:
            receipt.content, receipt.success = await settle_skill(
                origin.agent_id, skills, call.name, call.arguments, saved_content=receipt.content, saved_success=receipt.success,
            )
            receipt.status = "completed"
            if not settled:
                await persist()
            return
        if action == "invented_turn":
            receipt.content = '{"status":"error","error":"The model invented another conversation turn."}'
        elif action == "reject":
            receipt.content = json.dumps({"status": "error", "authorization_status": str(frame["status"])})
        elif action == "settle" and invocation is not None:
            receipt.content, receipt.success = invocation.content, invocation.success
        else:
            raise HarnessCheckpointError("The Rust conversation returned an invalid tool settlement.")
        receipt.continuation = None
        receipt.status = "completed"
        await persist()
        return


def _wire_tools(catalog: MountedMcpTools) -> list[dict[str, JsonValue]]:
    return [
        _BODY.validate_python({"type": "function", "name": name, "description": definition.description or "",
                              "parameters": definition.input_schema})
        for name, definition in sorted(catalog.definitions.items())
    ]


def _policies(catalog: MountedMcpTools, skills: Sequence[NativeSkill] | None) -> dict[str, ToolEffectPolicy]:
    if not skills:
        return catalog.effects
    if SKILL_TOOLS & catalog.definitions.keys():
        raise PermissionError("A mounted conversation tool collides with the skill catalogue.")
    return {**catalog.effects, **SKILL_POLICIES}


def _deep_message(message: TaskMessage) -> str:
    projected = message_history_text(message)
    if not message.text.strip():
        return projected
    # Keep the admitted text verbatim and append its canonical attachment references.
    return message.text + projected.removeprefix(message.text.strip())


def _wire_deep_history(history: Sequence[TaskMessage], agent_id: int) -> list[dict[str, JsonValue]]:
    results: list[dict[str, JsonValue]] = []
    for message in history:
        role = message_history_role(message, self_agent_id=agent_id)
        content = _deep_message(message)
        if role is not None and content:
            results.append({"role": role, "content": content})
    return results


def rust_deep_checkpoint(checkpoint: AgentRunCheckpoint) -> CheckpointAssessment | None:
    if _DEEP_KEY not in checkpoint.data:
        return None
    if (native := assess_native_checkpoint(checkpoint)) is not None:
        return native
    try:
        journal = _Journal.model_validate(checkpoint.data[_DEEP_KEY])
        last = journal.receipts()[-1:]
        waiting = bool(last and last[0].status == "waiting_for_authorization")
        if (isinstance(journal.origin, EmbeddedDeepInference) and str(journal.origin.run_id) == checkpoint.runtime_run_id
                and journal.is_consistent()
                and checkpoint.status == ("waiting_for_authorization" if waiting else "running")):
            return CheckpointAssessment(state="safe")
    except ValueError:
        pass
    return CheckpointAssessment(state="unsafe", reason="The Rust Deep checkpoint has an unresolved effect or invalid binding.")


async def _before_deep_effect(origin: EmbeddedDeepInference) -> None:
    async with get_db_session():
        try:
            await origin.authorize()
        except PermissionError as exc:
            raise ToolPermissionRejectedError("The live Deep submission no longer permits the action.") from exc


async def run_rust_deep(
    request: AgentRunRequest, binary: Path | None, *, on_message: Callable[[AIMessage], Awaitable[None]] | None,
) -> ExecutionResult:
    session_id, claim = request.deep_session_id, request.attempt_id
    save, reserve = request.save_checkpoint, request.control.reserve_conversation_tool
    if (session_id is None or claim is None or save is None or reserve is None or request.task_id is not None
            or request.limits.request_limit is None or request.limits.tool_call_limit is None
            or request.control.conversation_tool_lock is None):
        raise PermissionError("Rust Deep requires a live submission and durable tool admission.")
    if binary is None or not runtime_supports(binary, RuntimeFeature.INFERENCE_RECOVERY):
        raise RuntimeError("The installed Rust runtime does not support Deep.")
    origin = EmbeddedDeepInference(
        agent_id=request.agent_id, session_id=session_id, attempt_id=claim, run_id=request.run_id,
        model_id=request.model.id, model_code=request.model.code, reasoning_effort=request.model.reasoning_effort,
        request_limit=request.limits.request_limit,
    )
    await origin.authorize()
    llm = await llm_service.get_llm(origin.model_id, fresh=True)
    protocol = rust_turn_protocol(llm, binary) if llm is not None else None
    if llm is None or protocol is None:
        raise RuntimeError("Rust Deep requires a model with a supported native provider route.")
    openai_responses = rust_openai_stateless(llm)
    await release_db_transaction()
    previous = request.resume_checkpoint
    saved = None
    if previous is not None:
        assessment = await to_thread(rust_deep_checkpoint, previous)
        if assessment is None or not assessment.resumable:
            raise HarnessCheckpointError("The Rust Deep submission cannot resume its saved tool journal.")
        saved = _Journal.model_validate(previous.data[_DEEP_KEY])
    supports_external = runtime_supports(binary, RuntimeFeature.HARNESS_EXTERNAL_READS)
    if saved is not None and saved.external_reads and not supports_external:
        raise HarnessCheckpointError("The saved Deep external reads require the current Rust runtime.")
    catalog = await build_mounted_mcp_client(
        request.agent_id, conversation_only=True, include_effects=True, include_external=False,
        external_reads=supports_external and (saved is None or bool(saved.external_reads)),
        excluded_tool_names={_PROCESS_LAUNCH},
        resources={**dict(request.task_data), "authorization_context": origin.correlation_ref,
                   "before_tool_effect": partial(_before_deep_effect, origin)},
    )
    tools = _wire_tools(catalog)
    if saved is not None:
        journal = saved
        skills = await native_skills(request.agent_id) if journal.skills is not None else None
        if journal.skills is not None and not runtime_supports(binary, RuntimeFeature.HARNESS_SKILLS):
            raise HarnessCheckpointError("The saved Deep skills require the current Rust runtime.")
        if (journal.origin.model_copy(update={"attempt_id": claim}) != origin
                or (journal.protocol, journal.provider_id, journal.provider_url, journal.model_name)
                != (protocol, llm.llm_provider_id, llm.provider.base_url, llm.llm_name)
                or journal.openai_responses != openai_responses
                or journal.objective != request.objective or journal.tools != tools or journal.skills != skills
                or journal.policies != _policies(catalog, skills)
                or journal.external_reads != catalog.external_reads
                or journal.tool_limit != request.limits.tool_call_limit):
            raise HarnessCheckpointError("The Rust Deep checkpoint no longer matches the admitted submission.")
    else:
        skills = await native_skills(request.agent_id) if runtime_supports(binary, RuntimeFeature.HARNESS_SKILLS) else None
        message = TaskMessage.model_validate({**request.task_data, "text": request.objective})
        prompt = _deep_message(message)
        history = [TaskMessage.model_validate(item) for item in request.conversation_history]
        journal = _Journal(
            origin=origin, protocol=protocol, model_name=llm.llm_name, provider_id=llm.llm_provider_id,
            provider_url=llm.provider.base_url, objective=request.objective, prompt=prompt,
            instructions=f"{request.system_instructions}\n\n{ADMITTED_TURN_BOUNDARY}",
            history=_wire_deep_history(history, request.agent_id), tools=tools, policies=_policies(catalog, skills),
            skills=skills, external_reads=catalog.external_reads,
            tool_limit=request.limits.tool_call_limit, context_metadata={}, preparation_cost=0, preparation_time=0,
            openai_responses=openai_responses,
            chat_profile=chat_loop_profile(llm, binary, protocol, origin.reasoning_effort),
        )
    control = _RunControl(origin, request.driver_code, save, reserve, on_message, tool_lock=request.control.conversation_tool_lock)
    return await _run(control, binary, journal, catalog)


async def try_rust_tool_turn(
    turn: ConversationTurn, llm: LLM, *, selected: bool, eligible: bool, client: ExecutionEvidenceClient | None,
    checkpoint: HarnessRunCheckpoint | None, reasoning_effort: ReasoningEffort | None,
    history: Sequence[TaskMessage], prompt: str, instructions: str,
    context_metadata: dict[str, object], preparation_cost: float, preparation_time: float,
    tool_lock: Lock | None = None, fresh_legacy_local: bool = False,
) -> ConversationOutcome | None:
    previous = turn.resume_checkpoint
    raw = previous.data.get(_KEY) if previous is not None else None
    if raw is None and has_rust_tool_checkpoint(turn):
        raise RuntimeError("The saved Rust tool turn is incomplete.")
    if previous is not None and raw is None:
        return None
    if raw is None and not (eligible and (selected or fresh_legacy_local)):
        return None
    binary = runtime_binary(RuntimeFeature.CONVERSATION_TOOLS)
    audio = turn.origin == "voice"
    resolve = rust_voice_turn_protocol if audio else rust_text_chat_turn_protocol
    protocol = resolve(llm, binary) if binary is not None else None
    admit = turn.admit_inference
    if (not eligible or checkpoint is None or turn.save_checkpoint is None
            or admit is None or binary is None or protocol is None or client is None):
        if raw is not None:
            raise RuntimeError("The saved Rust tool turn is unavailable.")
        return None
    saved = _Journal.model_validate(raw) if raw is not None else None
    production_local = saved.production_local if saved is not None else fresh_legacy_local
    production_chat_ask = production_local and (
        saved.production_chat_ask if saved is not None else client.has_declared_production_chat_ask()
    )
    production_direct_read = production_local and protocol == "chat"
    production_sonnet_ask = (production_direct_read and production_chat_ask
                             and (llm.provider.catalog_code, llm.llm_name) == _PRODUCTION_SONNET)
    if production_local and (
        not _ordinary_internal_text(turn) or protocol != _production_local_protocol(llm, binary)
        or not runtime_supports(binary, RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS)
        or (not production_chat_ask and not client.has_declared_local_conversation_catalogue())
        or (production_chat_ask and (
            not client.has_declared_production_chat_ask()
            or not (production_sonnet_ask or (protocol == "responses" and rust_openai_stateless(llm)))
            or runtime_binary(RuntimeFeature.MCP_TOOL_INVOCATION) is None
            or not runtime_supports(binary, RuntimeFeature.HARNESS_EXTERNAL_READS)
            or not runtime_supports(binary, RuntimeFeature.CONVERSATION_EFFECT_CONTROL)
        ))
        or (production_direct_read and (
            turn.pending_interactions or reasoning_effort not in {None, "none"}
            or (llm.provider.catalog_code == "anthropic-api" and reasoning_effort != "none")
        ))
    ):
        if saved is not None:
            raise HarnessCheckpointError("The saved local Chat no longer has its admitted scope or catalogue.")
        return None
    editor = _document_editor_scope(turn)
    process_editor = _process_editor_scope(turn)
    if turn.editor_tool_surface is not None and (
            (editor is None and process_editor is None)
            or not runtime_supports(binary, RuntimeFeature.CONVERSATION_EFFECT_CONTROL)):
        if saved is not None:
            raise HarnessCheckpointError("The saved editor scope is unavailable.")
        return None
    if turn.desktop_screen_session is not None and not runtime_supports(binary, RuntimeFeature.CONVERSATION_EFFECT_CONTROL):
        if saved is not None:
            raise HarnessCheckpointError("The saved desktop capture requires the current Rust runtime.")
        return None
    voice_gateway = audio and rust_voice_uses_chat_gateway(llm, binary)
    rust_transport = not (voice_gateway or (not audio and rust_text_chat_uses_gateway(llm, binary)))
    slots = chat_history_slots(history, turn.agent_id) if saved is None else []
    media = (saved.round_attachments if saved is not None else
             build_round_attachment_manifest(slots, turn.messages, prompt, language=turn.language)
             if turn.origin == "text" else None)
    if media is not None and not runtime_supports(binary, RuntimeFeature.PRODUCTION_EMBEDDED_HARNESS):
        if saved is not None:
            raise HarnessCheckpointError("The saved Chat attachments require the current Rust runtime.")
        return None
    if production_local and (not rust_transport or (media is not None and not immutable_document_attachment_manifest(media))):
        if saved is not None:
            raise HarnessCheckpointError("The saved local Chat cannot change its media or transport.")
        return None
    if production_direct_read and (media is not None or any(
        message.get(key) for message in turn.messages for key in ("files", "file_ids", "attachments", "resource_uris")
    )):
        if saved is not None:
            raise HarnessCheckpointError("The saved local Chat cannot change its text-only scope.")
        return None
    if production_chat_ask and media is not None:
        if saved is not None:
            raise HarnessCheckpointError("The saved Chat read cannot change its media scope.")
        return None
    openai_responses = rust_openai_stateless(llm)
    responses_profile = (portable_responses_profile(llm, reasoning_effort)
                         if protocol == "responses" and not openai_responses else None)
    voice_bound = voice_gateway or (audio and responses_profile is not None)
    if media is not None and (responses_profile is not None or not rust_transport):
        # These two routes are qualified for text history only. Preserve the
        # previous attachment handler instead of sending incomplete input.
        if saved is not None:
            raise HarnessCheckpointError("The saved Chat route does not support attachments.")
        return None
    supports_profile, fallback = await select_fallback(
        turn.agent_id, llm.id, binary, protocol, RuntimeFeature.CONVERSATION_PROFILE_FALLBACK,
        restoring=saved is not None, saved=saved.fallback if saved is not None else None,
        purpose=LLMCallPurpose.CONVERSATION_AUDIO if audio else LLMCallPurpose.CONVERSATION_TEXT,
        allow_configured_gateway=not audio and media is None,
        allow_voice_cross_protocol=audio and not voice_bound,
        bind_protocol=voice_bound, voice_bound_primary=llm if voice_bound else None,
    )
    if not supports_profile:
        return None
    if production_local and fallback is not None:
        if saved is not None:
            raise HarnessCheckpointError("The saved local Chat cannot change its provider route.")
        return None
    await release_db_transaction()

    if production_local and saved is None and media is not None:
        async def eligible_pngs() -> bool:
            async with get_db_session():
                return await local_chat_png_attachments_are_eligible(media, llm, agent_id=turn.agent_id)

        if not await run_preparation(turn, eligible_pngs):
            return None

    async def load_catalog() -> MountedMcpTools | None:
        async with get_db_session():
            return await client.conversation_catalog(
                allow_external_reads=not production_local and runtime_supports(binary, RuntimeFeature.HARNESS_EXTERNAL_READS),
                allow_enabled_stdio=audio or (
                    turn.origin == "text" and turn.messaging_context.get("platform") == "internal"
                ),
                production_chat_ask=production_chat_ask, restoring=saved is not None,
            )

    catalog = await run_preparation(turn, load_catalog)
    if catalog is None:
        if raw is not None:
            raise RuntimeError("The saved Rust tool catalogue is unavailable.")
        return None
    proven_direct_catalog = (
        len(catalog.external_reads) == 1 and not catalog.native_names and catalog.definitions.keys() == catalog.external_reads.keys()
        if production_sonnet_ask else
        bool(catalog.native_names) and not catalog.external_reads and catalog.definitions.keys() == catalog.native_names
    )
    if production_direct_read and (not proven_direct_catalog or any(policy != "read" for policy in catalog.effects.values())):
        if saved is not None:
            raise HarnessCheckpointError("The saved direct Chat no longer has its exact read catalogue.")
        return None
    if production_local and saved is None and turn.pending_interactions and (
        not _groq_waiting_process_followup(turn, llm) or reasoning_effort != "low" or catalog.external_reads
        or not {"process_prepare", _PROCESS_LAUNCH} <= catalog.native_names
    ):
        return None
    if process_editor is not None:
        from app.process.facade import process_editor_can_update

        # Preserve the complete historical catalogue if it offers any
        # unqualified action. Update and restore use the same owner chain.
        editor_writes = _PROCESS_EDITOR_REVISION_WRITES & catalog.native_names
        required = _PROCESS_EDITOR_RESTORE if editor_writes == {"process_restore"} else _PROCESS_EDITOR_UPDATE
        if (not required <= catalog.native_names
                or not _PROCESS_EDITOR_UNQUALIFIED.isdisjoint(catalog.native_names)
                or not await process_editor_can_update(process_editor.code, turn.agent_id)):
            if saved is not None:
                raise PermissionError("The saved Process editor no longer has the admitted capability or write scope.")
            return None
        await release_db_transaction()
    tools = _wire_tools(catalog)
    process_evidence = _PROCESS_LAUNCH in catalog.native_names
    if process_evidence and not runtime_supports(binary, RuntimeFeature.CONVERSATION_PROCESS_EVIDENCE):
        if saved is not None:
            raise HarnessCheckpointError("The saved Process launch evidence requires the current Rust runtime.")
        return None
    supports_skills = runtime_supports(binary, RuntimeFeature.HARNESS_SKILLS)
    if saved is not None and saved.skills is not None and not supports_skills:
        raise HarnessCheckpointError("The saved Chat skills require the current Rust runtime.")
    skills = (await run_preparation(turn, lambda: native_skills(turn.agent_id))
              if saved is None or saved.skills is not None else None)
    if skills and not supports_skills:
        return None
    if not supports_skills:
        skills = None
    if production_direct_read and skills:
        if saved is not None:
            raise HarnessCheckpointError("The saved direct Chat cannot acquire a Skill catalogue.")
        return None
    chat_profile = (saved.chat_profile if saved is not None and not production_direct_read else
                    chat_loop_profile(llm, binary, protocol, reasoning_effort))
    if saved is not None and (
        not isinstance(saved.origin, EmbeddedRoundInference) or saved.origin.round_id != turn.round_id
        or saved.origin.agent_id != turn.agent_id or saved.origin.audio != audio
        or saved.origin.driver_code != turn.driver_code or saved.origin.model_id != llm.id
        or saved.origin.model_code != llm.code or saved.origin.reasoning_effort != reasoning_effort
        or (saved.protocol, saved.provider_id, saved.provider_url, saved.model_name)
        != (protocol, llm.llm_provider_id, llm.provider.base_url, llm.llm_name)
        or saved.rust_transport != rust_transport
        or saved.openai_responses != openai_responses
        or saved.responses_profile != responses_profile
        or (production_direct_read and saved.chat_profile != chat_profile)
        or saved.desktop_screen_session != turn.desktop_screen_session
        or saved.document_editor != editor
        or saved.process_editor != process_editor
        or saved.objective != (turn.source_request or turn.objective) or saved.tools != tools
        or saved.external_reads != catalog.external_reads
        or saved.skills != skills or saved.policies != _policies(catalog, skills)
        or saved.process_evidence != process_evidence
    ):
        raise PermissionError("The saved Rust tool turn or its catalogue changed.")
    admission = await admit(ResolvedModel(
        id=llm.id, code=llm.code, model_name=llm.llm_name, label=llm.label,
        requested_effort="standard", reasoning_effort=reasoning_effort,
    ))
    if admission.tool_call_limit is None or admission.reserve_tool is None:
        raise RuntimeError("The Rust conversation has no durable tool allowance.")
    origin = EmbeddedRoundInference(
        round_id=turn.round_id, run_id=turn.round_id, attempt_id=admission.attempt_id, agent_id=turn.agent_id,
        driver_code=turn.driver_code, model_id=llm.id, model_code=llm.code, audio=audio,
        reasoning_effort=reasoning_effort, request_limit=admission.request_limit,
    )
    journal = saved or _Journal(
        origin=origin, protocol=protocol, rust_transport=rust_transport, model_name=llm.llm_name,
        provider_id=llm.llm_provider_id, provider_url=llm.provider.base_url,
        objective=turn.source_request or turn.objective, prompt=prompt,
        instructions=f"{instructions}\n\n{CONVERSATION_TURN_BOUNDARY}",
        history=[body for _, body in slots],
        tools=tools, policies=_policies(catalog, skills), skills=skills, external_reads=catalog.external_reads,
        process_evidence=process_evidence,
        production_local=production_local, production_chat_ask=production_chat_ask,
        fallback=fallback,
        openai_responses=openai_responses,
        responses_profile=responses_profile,
        chat_profile=chat_profile,
        round_attachments=media,
        desktop_screen_session=turn.desktop_screen_session,
        document_editor=editor,
        process_editor=process_editor,
        tool_limit=admission.tool_call_limit,
        context_metadata=_BODY.validate_python(context_metadata), preparation_cost=preparation_cost,
        preparation_time=preparation_time,
    )
    if journal.origin.request_limit != admission.request_limit or journal.tool_limit != admission.tool_call_limit:
        raise PermissionError("The saved Rust conversation has different execution limits.")
    control = _RunControl(origin, turn.driver_code, turn.save_checkpoint, admission.reserve_tool,
                          turn.publish_progress, turn, checkpoint, tool_lock)
    result = await _run(control, binary, journal, catalog)
    metadata = {"waiting_for_authorization": True} if result.disposition == "waiting_for_authorization" else {}
    return ConversationOutcome(text=result.result, metadata=metadata, execution_result=result)


async def _run(
    control: _RunControl, binary: Path, journal: _Journal, catalog: MountedMcpTools,
) -> ExecutionResult:
    if journal.chat_profile is not None and not runtime_supports(binary, RuntimeFeature.PROFILED_CHAT_LOOP):
        raise HarnessCheckpointError("The saved conversation Chat profile requires the current Rust runtime.")
    origin = control.origin
    deep = isinstance(origin, EmbeddedDeepInference)
    govern_effects = runtime_supports(binary, RuntimeFeature.CONVERSATION_EFFECT_CONTROL)
    project_reply = runtime_supports(binary, RuntimeFeature.CONVERSATION_REPLY_PROJECTION)
    voice_cross = journal.fallback is not None and journal.fallback.voice_cross_protocol
    voice_fenced_fallback = voice_cross or journal.voice_gateway_fallback or journal.voice_portable_fallback
    if voice_fenced_fallback and not runtime_supports(binary, RuntimeFeature.VOICE_SECONDARY_PROTOCOL_FALLBACK):
        raise HarnessCheckpointError("The admitted Voice fallback requires the current Rust runtime.")
    suspend_in_rust = govern_effects or deep or bool(journal.external_reads)
    assert origin.request_limit is not None
    lineage = {"deep_session_id": str(origin.session_id)} if deep else {"conversation_round_id": str(origin.round_id)}
    result = ExecutionResult(prompt=journal.prompt, system_prompt=journal.instructions, success=False,
        cost=journal.preparation_cost, execution_time=journal.preparation_time, metadata={
            **journal.context_metadata, **lineage,
            "inference_backend": "rust_deep" if deep else "rust_conversation_tools", "run_id": str(origin.run_id),
            "agent_id": origin.agent_id, "driver_code": control.driver_code,
            "model_id": origin.model_id, "model_name": journal.model_name, "llm_call_ids": [],
        },
    )
    existing = len(journal.entries)
    editor_reads = _historical_editor_reads(journal)
    if not journal.is_consistent():
        raise HarnessCheckpointError("The Rust conversation has an unsafe saved tool operation.")
    editor_writes = _historical_process_writes(journal.receipts()) if journal.process_editor is not None else {}

    if journal.external_reads:
        async def authorize_external_read() -> None:
            async with get_db_session():
                await control.current()
            if journal.production_chat_ask:
                [(name, binding)] = journal.external_reads.items()
                async with get_db_session():
                    if not await catalog.client.current_chat_ask_binding(name, catalog.definitions[name].input_schema, binding):
                        raise PermissionError("The admitted Chat read no longer has the same Service and Connection.")

        catalog.client.bind_external_read_guard(authorize_external_read)

    async def persist(*, waiting: bool = False) -> None:
        await release_db_transaction()
        receipts = journal.receipts()
        effects = [receipt.evidence() for receipt in receipts]
        if control.checkpoint is not None:
            control.checkpoint.effects[:] = effects
        await control.save(AgentRunCheckpoint(
            control.driver_code, str(origin.run_id), "waiting_for_authorization" if waiting else "running",
            data={"version": 5, "effects": effects, (_DEEP_KEY if deep else _KEY): journal.model_dump(mode="json"),
                  "resume_safe": all(receipt.status != "started" or receipt.policy == "read" for receipt in receipts)},
        ))

    async def publish(message: AIMessage, *, replay: bool) -> None:
        result.add_message(message.model_copy(deep=True))
        if not replay and control.publish_progress is not None:
            await control.publish_progress(message)

    def failed_opening(failed: FailedOpening) -> None:
        result.cost += failed.cost
        result.metadata["llm_call_ids"].extend(str(key) for key in failed.call_ids)

    entry: _Inference | None = None
    tool_allowed = False
    terminal_text: str | None = None
    projected_reply: str | None = None
    recover_inferences = runtime_supports(binary, RuntimeFeature.INFERENCE_RECOVERY)
    history = LoopReplay(native=runtime_supports(binary, RuntimeFeature.HARNESS_LOOP_REPLAY))
    try:
        await release_db_transaction()
        async with native_process(binary, "task-effects" if suspend_in_rust else "task-loop") as process:
            await history.open(process, {
                "protocol": journal.protocol, "history": journal.history, "prompt": journal.prompt,
                "instructions": journal.instructions, "tools": journal.tools, "request_limit": origin.request_limit,
                "tool_limit": journal.tool_limit, "reasoning_events": True, "conversation_tools": True,
                "recover_inferences": recover_inferences, "skills": skill_manifest(journal.skills),
                "external_reads": sorted(journal.external_reads),
                "conversation_effect_control": govern_effects,
                "project_reply": project_reply,
                "process_evidence": journal.process_evidence,
                "profile_fallback": journal.fallback is not None,
                **({"voice_profile_fallback": True, "fallback_protocol": "responses"} if voice_cross else {}),
                "openai_responses": journal.openai_responses,
                "responses_profile": journal.responses_profile.model_dump(mode="json") if journal.responses_profile else None,
                "fallback_openai_responses": journal.fallback is not None and journal.fallback.openai_responses,
                "chat_profile": journal.chat_profile.model_dump(mode="json") if journal.chat_profile else None,
                "fallback_chat_profile": (journal.fallback.chat_profile.model_dump(mode="json")
                                          if journal.fallback and journal.fallback.chat_profile else None),
            }, origin.attempt_id, journal.entries, journal.policies)
            while True:
                frame = await history.next_frame(process)
                if frame["kind"] != "tool":
                    history.before_boundary(entry)
                await control.current()
                if frame["kind"] == "infer":
                    await authorize_active_skills(origin.agent_id, journal.skills, frame.get("active_skills"))
                    slot = history.inference(frame, journal.entries)
                    if slot >= origin.request_limit:
                        raise RuntimeError("The Rust conversation reached its inference allowance.")
                    replay = slot < existing
                    entry = journal.entries[slot] if replay else _Inference(id=uuid4(), attempt_id=origin.attempt_id)
                    secondary = frame.get("secondary") is True
                    prior_reason = journal.entries[slot - 1].fallback_reason if slot else None
                    if secondary != (prior_reason is not None):
                        raise HarnessCheckpointError("The Rust conversation changed its enrolled provider route.")
                    if not replay:
                        entry.fallback_reason = prior_reason
                    if recover_inferences:
                        decision = await negotiate_native_inference(
                            process, entry.id if replay else None, tail=slot + 1 == existing,
                            new_lease=entry.attempt_id != origin.attempt_id, tool_receipts=bool(entry.receipts),
                            bound_slot=history.native,
                        )
                        if replay and decision == "start":
                            await origin.authorize(model_loop=True)
                            entry.attempt_id = origin.attempt_id
                            await persist()
                            replay = False
                    if slot >= existing:
                        await origin.authorize(model_loop=True)
                        journal.entries.append(entry)
                        await persist()
                    bound = journal.origin.model_copy(update={"attempt_id": entry.attempt_id})
                    inference_id = entry.logical_id
                    body = _BODY.validate_python(frame["body"])
                    request = ProtocolInferenceRequest(
                        schema_version=("galaris.round-attachment-inference-request/v1" if journal.round_attachments
                                        else "galaris.protocol-inference-request/v1"),
                        round_attachments=journal.round_attachments,
                        llm_id=bound.model_id, agent_id=bound.agent_id, agent_run_id=bound.run_id,
                        conversation_round_id=bound.round_id if isinstance(bound, EmbeddedRoundInference) else None,
                        deep_session_id=bound.session_id if isinstance(bound, EmbeddedDeepInference) else None,
                        embedded_origin=bound, protocol=journal.protocol,
                        prompt=journal.prompt, system_prompt=journal.instructions,
                        purpose=bound.purpose, correlation_ref=bound.correlation_ref, reasoning_effort=bound.reasoning_effort,
                        rust_transport=journal.rust_transport, rust_chat_stream=journal.protocol == "chat",
                        preserve_message_history=True,
                        native_chat_thinking_tags=journal.chat_profile.thinking_tags if journal.chat_profile else None,
                        allow_profile_fallback=False, profile_fallback_resolved=True,
                        body={**body, "model": bound.model_code},
                    )
                    reply_filter = None if project_reply else ConversationReplyFilter()

                    async def delta(fragment: str, *, key: UUID = inference_id, old: bool = replay,
                                    filter_: ConversationReplyFilter | None = reply_filter) -> None:
                        if text := fragment if filter_ is None else filter_.feed(fragment):
                            await publish(AIMessage(type="text", content=text, stream_id=f"{key}:answer"), replay=old)

                    async def thinking(stream_id: str, text: str, *, key: UUID = inference_id, old: bool = replay) -> None:
                        await publish(AIMessage(type="tool", tool_name="thinking", content=text,
                                                stream_id=f"{key}:{stream_id}"), replay=old)

                    async def infer(*, call: ProtocolInferenceRequest = request, current: _Inference = entry,
                                    old: bool = replay, on_delta: Callable[[str], Awaitable[None]] = delta,
                                    on_reasoning: Callable[[str, str], Awaitable[None]] = thinking,
                                    ordinal: int = slot) -> AIResult:
                        async with get_db_session():
                            async def relay(request: ProtocolInferenceRequest, key: UUID, restored: bool,
                                            opened: Opened | None) -> AIResult:
                                return await relay_native_turn(
                                    process, request, inference_id=key, replay=restored,
                                    on_text=on_delta, on_reasoning=on_reasoning,
                                    on_opened=opened,
                                )

                            async def primary_refusal() -> str | None:
                                await origin.authorize(model_loop=True)
                                primary = await llm_service.get_llm(origin.model_id, fresh=True)
                                if (primary is None or primary.code != origin.model_code
                                        or (primary.llm_provider_id, primary.provider.base_url, primary.llm_name)
                                        != (journal.provider_id, journal.provider_url, journal.model_name)):
                                    raise HarnessCheckpointError("The admitted primary Voice route changed.")
                                if journal.voice_gateway_fallback:
                                    primary_supported = rust_voice_uses_chat_gateway(primary, binary)
                                elif journal.voice_portable_fallback:
                                    primary_supported = rust_voice_uses_portable_responses(primary, binary)
                                else:
                                    primary_supported = (primary.provider.catalog_code == "deepseek"
                                                         and rust_turn_protocol(primary, binary) == "chat")
                                if not primary_supported:
                                    raise HarnessCheckpointError("The admitted primary Voice transport changed.")
                                if primary.provider.is_active:
                                    return None
                                if ordinal != 0 or existing != 0 or len(journal.entries) != 1 or journal.receipts():
                                    raise HarnessCheckpointError("The primary Voice route is inactive after submission; no fallback is allowed.")
                                return VOICE_PRIMARY_INACTIVE

                            return await relay_profiled_turn(
                                process, call, current, journal.fallback, restored=old, relay=relay,
                                persist=persist, record_failure=failed_opening,
                                voice_pre_submit_refusal=primary_refusal if voice_fenced_fallback else None,
                            )

                    inference = await run_preparation(control.turn, infer) if control.turn is not None else await infer()
                    terminal_text = inference.result
                    if project_reply:
                        tail, projected_reply = await receive_reply_projection(process)
                    else:
                        assert reply_filter is not None
                        tail = reply_filter.finish()
                        guard = ConversationReplyFilter(strip_leading=False)
                        guard.feed(inference.result)
                        guard.finish()
                        tool_allowed = not guard.truncated
                    if tail:
                        await publish(AIMessage(type="text", content=tail, stream_id=f"{inference_id}:answer"), replay=replay)
                    result.metadata["llm_call_ids"].append(inference.metadata["llm_call_id"])
                    result.usage = result.usage.merged(inference.usage)
                    result.cost += inference.cost
                    result.execution_time += inference.execution_time
                elif frame["kind"] == "tool":
                    if entry is None:
                        raise RuntimeError("The Rust conversation reached its tool allowance.")
                    receipt_index, ordinal = history.receipt(frame, entry)
                    if ordinal >= journal.tool_limit:
                        raise RuntimeError("The Rust conversation reached its tool allowance.")
                    call = _Call.model_validate(tool_call(frame))
                    external = call.name in journal.external_reads
                    if external != (frame.get("external_read") is True):
                        raise PermissionError("The Rust tool no longer matches its saved catalogue source.")
                    policy = journal.policies.get(call.name)
                    if policy is None:
                        raise PermissionError("The tool is outside the mounted conversation catalogue.")
                    reused = receipt_index < len(entry.receipts)
                    one_use_read = journal.production_chat_ask and external
                    if reused:
                        receipt = entry.receipts[receipt_index]
                        if not history.native and (receipt.call != call or receipt.policy != policy):
                            raise PermissionError("The Rust tool no longer matches its saved arguments.")
                        if one_use_read and receipt.status == "started":
                            raise HarnessCheckpointError("The started Chat read has no usable receipt. It was not replayed.")
                    else:
                        if not await control.reserve(ordinal):
                            raise PermissionError("Galaris did not reserve this conversation tool.")
                        receipt = _Receipt(call=call, operation_id=uuid4(), policy=policy)
                        entry.receipts.append(receipt)
                        await persist()
                    completed = receipt.status == "completed"
                    # A live call can interrupt a read immediately, but it
                    # must not tear down the transport during an actual effect.
                    voice_read = isinstance(origin, EmbeddedRoundInference) and origin.audio and policy == "read"
                    lock = control.tool_lock if not voice_read else None
                    try:
                        async with (lock if lock is not None else nullcontext()):
                            if govern_effects:
                                await _settle_native(control, catalog, receipt, process, permit=None if project_reply else tool_allowed,
                                    skills=journal.skills, persist=persist, editor_read=editor_reads.get(receipt.operation_id),
                                    production_chat_ask=one_use_read)
                            else:
                                await _settle_legacy(control, catalog, receipt, permit=tool_allowed,
                                                     skills=journal.skills, persist=persist)
                    except _AwaitingApproval:
                        if suspend_in_rust:
                            await process.send({"kind": "suspend", "call_id": call.call_id, "reason": "authorization"})
                            stopped = await process.receive("suspended")
                            if stopped["call_id"] != call.call_id or stopped["reason"] != "authorization" or await process.wait():
                                raise RuntimeError("The Rust conversation did not stop at the pending tool call.") from None
                        raise
                    assert receipt.content is not None
                    if call.name == _DESKTOP_CAPTURE and receipt.success:
                        await _verify_desktop_capture(control, receipt)
                    if completed and journal.document_editor is not None and call.name in _EDITOR_WRITES and receipt.success:
                        await _verify_editor_effect(control, receipt)
                    if (completed and journal.process_editor is not None
                            and call.name in _PROCESS_EDITOR_REVISION_WRITES and receipt.success):
                        await _verify_process_editor_saved_revision(control, receipt, editor_writes.get(receipt.operation_id))
                    loaded = bool(journal.skills) and call.name == LOAD_SKILL and receipt.success
                    preview = ({"status": "loaded"} if loaded
                               else compact_tool_return(json.loads(receipt.content), max_chars=24_000))
                    await publish(AIMessage(
                        type="tool", tool_name=call.name, tool_arguments=call.arguments,
                        tool_call_external_id=call.call_id, content=json.dumps(preview, ensure_ascii=False),
                        tool_result=as_dict(preview) or None, success=receipt.success, stream_id=str(receipt.operation_id),
                    ), replay=completed)
                    await process.send({
                        "kind": "receipt", "call_id": call.call_id, "content": receipt.content,
                        "success": receipt.success,
                        **({"discard_assistant_text": not tool_allowed} if not project_reply else {}),
                        "skill_loaded": loaded,
                        "external_read": external,
                    })
                    history.acknowledged()
                    result.usage.tool_calls = ordinal + 1
                else:
                    text = ((projected_reply or "") if project_reply else conversation_reply_text(str(frame["text"]))).strip()
                    if not text or frame["text"] != terminal_text or not history.ended(frame, journal.entries) or await process.wait():
                        raise RuntimeError("The Rust tool turn did not return a complete answer.")
                    result.reconcile_terminal_text(text)
                    result.success = True
                    return result
    except _AwaitingApproval as exc:
        result.disposition = "waiting_for_authorization"
        result.schema_version = "galaris.execution-result/v2"
        result.authorization_requests = [exc.request_id]
        result.reconcile_terminal_text("")
        return result
    except Exception as exc:
        if control.turn is not None:
            raise ConversationExecutionError(str(exc), execution_result=result) from exc
        raise
