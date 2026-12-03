"""Compatibility transport for the SQLx provider reservation."""

from dataclasses import asdict
from datetime import datetime
from pathlib import Path
from typing import Any, Literal, NoReturn
from uuid import UUID

from pydantic import BaseModel, Field, PrivateAttr, TypeAdapter

from core import settings
from core.database import NativePostgresError, get_db_session
from core.i18n import tr
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_supports
from core.params import runtime_settings
from core.util import get_encryption_service
from .budget import BudgetUnavailable, Envelope
from .call_capture import InferenceOwner, TextCallCapture
from .embedded_runtime import (
    EmbeddedDeepInference, EmbeddedRequestLimitExceeded, EmbeddedRoundInference, EmbeddedTaskInference,
)
from .inference_transport import NativeInferenceCommand
from .models import LLMCall
from .subscription_policy import LLMExecutionAuthority, MailSubscriptionAccessError, SubscriptionAccessError

def _startup(binary: Path) -> dict[str, object]:
    if settings.ENCRYPTION_MASTER_KEY and runtime_supports(binary, RuntimeFeature.CONVERSATION_CHECKPOINT_CODEC):
        return {"checkpoint_key": get_encryption_service().native_key()}
    return {}


_command = NativeInferenceCommand("llm-call-admission", RuntimeFeature.PHYSICAL_CALL_ADMISSION, startup=_startup)
_payload = TypeAdapter(dict[str, Any])
_fields = (
    "deep_session_id", "deep_submission_id", "task_id", "task_attempt_id", "agent_run_id",
    "conversation_round_id", "process_run_id", "media_generation_id", "requester_user_id",
    "correlation_ref", "api_token_label", "purpose", "agent_id", "llm_id", "provider_name",
    "fallback_profile_id", "fallback_from_llm_id", "fallback_reason", "provider_code",
    "requested_model", "effective_model", "reasoning_effort", "stream", "request_messages",
    "prompt", "system_prompt", "is_subscription",
)


ConversationOrigin = EmbeddedRoundInference | EmbeddedDeepInference


class _RoundAccess(BaseModel):
    kind: Literal["round"]
    room_id: UUID
    checkpoint: str | None = None  # Protocol 44 supplied the ciphertext here.


class _DeepAccess(BaseModel):
    kind: Literal["deep"]
    room_id: UUID
    checkpoint: str | None = None
    requester_user_id: int
    driver_code: str
    target: dict[str, object]
    workspace_id: UUID | None
    workspace_bound: bool


_access = TypeAdapter(_RoundAccess | _DeepAccess)
_conversation_denials = {
    "incomplete": "The request has no complete conversation identity.",
    "round_missing": "The conversation inference attempt does not exist.",
    "round_mode": "The conversation inference does not match the round's run and mode.",
    "round_model": "The conversation inference does not match the admitted driver, model and request limit.",
    "round_inactive": "The conversation inference attempt is no longer active.",
    "round_contact": "The conversation contact authorization is no longer active.",
    "deep_inactive": "The embedded Deep submission is no longer active.",
    "deep_model": "The Deep inference does not match the admitted submission, model and request limit.",
    "changed": "The conversation inference authority changed during provider admission.",
    "checkpoint_invalid": "The encrypted conversation checkpoint is invalid.",
}


async def _check_conversation_access(origin: ConversationOrigin, raw: bytes) -> None:
    from app.conversation import authorize_deep_inference_access, authorize_round_inference_access

    proof = _access.validate_json(raw)
    # The ACL bridge may reconcile its own Mail consent receipt or checkout
    # metadata. It never writes the provider call or holds its durable lease.
    async with get_db_session():
        if isinstance(proof, _RoundAccess) and isinstance(origin, EmbeddedRoundInference):
            await authorize_round_inference_access(
                origin.round_id, proof.room_id, origin.agent_id, checkpoint=proof.checkpoint,
            )
        elif isinstance(proof, _DeepAccess) and isinstance(origin, EmbeddedDeepInference):
            await authorize_deep_inference_access(
                proof.room_id, proof.requester_user_id, origin.agent_id, driver_code=proof.driver_code,
                target=proof.target, workspace=proof.workspace_id, workspace_bound=proof.workspace_bound,
                checkpoint=proof.checkpoint,
            )
        else:
            raise NativePostgresError("Native call admission returned the wrong access scope.")


class Reservation(BaseModel):
    state: Literal[
        "admitted", "saturated", "subscription_policy", "provider_unavailable", "missing_inference",
        "lost_lease", "budget_busy", "budget_exhausted", "shared_round",
        "task_denied", "request_limit", "subscription_denied",
        "conversation_denied", "conversation_access_denied",
        "conversation_waiting_authorization",
    ]
    started_at: datetime | None = None
    created_at: datetime | None = None
    user_id: int | None = None
    requester_user_id: int | None = None
    reason: str | None = None
    windows: list[Envelope] = Field(default_factory=list[Envelope])
    _access_error: Exception | None = PrivateAttr(default=None)

    @classmethod
    def decode(cls, payload: object, access_error: Exception | None) -> "Reservation":
        outcome = cls.model_validate(payload)
        if (access_error is not None) != (outcome.state == "conversation_access_denied"):
            raise NativePostgresError("Native call admission did not acknowledge the Conversation access decision.")
        outcome._access_error = access_error
        return outcome

    async def verify(self) -> None:
        match self.state:
            case "provider_unavailable":
                raise LookupError("LLM provider is unavailable.")
            case "missing_inference":
                raise LookupError("Inference not found.")
            case "lost_lease":
                from .inference_store import LostInferenceLease

                raise LostInferenceLease("This inference attempt no longer owns execution.")
            case "budget_busy":
                raise BudgetUnavailable([], busy=True)
            case "budget_exhausted":
                raise BudgetUnavailable(self.windows)
            case "shared_round":
                raise BudgetUnavailable([], detail={
                    "code": "inference_budget_shared_round",
                    "message": "This shared response has no single budget owner.",
                })
            case "task_denied":
                _deny_task(self.reason)
            case "request_limit":
                raise EmbeddedRequestLimitExceeded("The embedded execution has reached its model request limit.")
            case "conversation_denied":
                if self.reason == "checkpoint_key_missing":
                    raise NativePostgresError("Native conversation admission has no checkpoint key.")
                reason = _conversation_denials.get(self.reason or "")
                if reason is None:
                    raise NativePostgresError("Native call admission returned an invalid Conversation decision.")
                raise PermissionError(reason)
            case "conversation_waiting_authorization":
                from app.agent.contracts import ToolAuthorizationPending

                raise ToolAuthorizationPending("Galaris is waiting for a tool authorization.")
            case "conversation_access_denied":
                if self._access_error is None:
                    raise NativePostgresError("Native call admission did not provide its Conversation access decision.")
                raise self._access_error
            case "subscription_denied":
                if self.reason not in {
                    "subscription_mail_background", "subscription_confirmation_required",
                    "subscription_owner_required", "subscription_owner_invalid",
                    "subscription_messenger_unlinked", "subscription_user_mismatch",
                    "subscription_requester_unknown",
                }:
                    raise NativePostgresError("Native call admission returned an invalid subscription decision.")
                message = await tr(f"llm_api.errors.{self.reason}")
                if self.reason == "subscription_mail_background":
                    raise MailSubscriptionAccessError(message)
                raise SubscriptionAccessError(message)
            case "admitted" | "saturated" | "subscription_policy":
                pass

    def apply(self, call: LLMCall, call_id: UUID, owner: InferenceOwner | None, user_id: int | None,
              *, scoped: bool) -> None:
        if self.started_at is None or self.created_at is None:
            raise NativePostgresError("Native call admission did not provide its timestamps.")
        call.id = call_id
        call.inference_attempt_id = owner.attempt_id if owner else None
        call.user_id = self.user_id
        if scoped:
            call.requester_user_id = self.requester_user_id
        call.created_by = call.updated_by = user_id
        call.started_at = self.started_at
        call.created_at = call.updated_at = self.created_at
        call.response_text = call.reasoning = call.raw_response = ""
        call.tool_calls = []
        call.usage = {}
        call.input_tokens = call.output_tokens = call.total_tokens = 0
        call.cache_read_tokens = call.cache_write_tokens = call.reasoning_tokens = 0
        call.cost = call.inference_cost = call.duration = 0.0
        call.cost_estimated = True


def _deny_task(reason: str | None) -> NoReturn:
    from app.agent.contracts import ChildWaitRequested, ConsoleReceiptRequired, ToolAuthorizationPending

    match reason:
        case "waiting_children":
            raise ChildWaitRequested("The task is waiting for contributions from its children.")
        case "console_receipt":
            raise ConsoleReceiptRequired("The task needs its original Console receipt before another model request.")
        case "tool_authorization":
            raise ToolAuthorizationPending("Galaris is waiting for a tool authorization.")
        case "inactive":
            raise PermissionError("The task inference attempt is no longer active.")
        case "missing_run":
            raise PermissionError("The task attempt has no admitted agent run.")
        case "wrong_run":
            raise PermissionError("The task inference does not match the admitted run.")
        case "wrong_model":
            raise PermissionError("The task inference does not match the admitted run and model.")
        case "wrong_driver":
            raise PermissionError("The task attempt does not belong to the internal Pydantic harness.")
        case "incomplete":
            raise PermissionError("The request has no complete Task attempt identity.")
        case _:
            raise NativePostgresError("Native call admission returned an invalid Task decision.")


def supported() -> bool:
    return _command.supported()


def supports_scoped() -> bool:
    return _command.supported(RuntimeFeature.SCOPED_CALL_ADMISSION)


def supports_conversations() -> bool:
    return _command.supported(RuntimeFeature.CONVERSATION_CALL_ADMISSION)


def start() -> None:
    _command.start()


async def stop() -> None:
    await _command.stop()


def encode(call: LLMCall, capture: TextCallCapture | None, *, call_id: UUID, provider_id: int,
           priority: int, owner: InferenceOwner | None, user_id: int | None,
           authority: LLMExecutionAuthority | None, scoped: bool,
           embedded_task: EmbeddedTaskInference | None = None, internal_task: bool = False,
           conversation: ConversationOrigin | None = None) -> bytes:
    task: dict[str, object] | None = None
    if embedded_task is not None:
        task = {
            "kind": "embedded", "model_id": embedded_task.model_id, "model_code": embedded_task.model_code,
            "reasoning_effort": embedded_task.reasoning_effort, "executor_profile_effort": embedded_task.executor_profile_effort,
            "request_limit": embedded_task.request_limit or runtime_settings.TASK_AGENT_MAX_REQUESTS,
        }
    elif internal_task:
        task = {"kind": "internal"}
    conversation_scope: dict[str, object] | None = None
    if conversation is not None:
        conversation_scope = {
            "attempt_id": conversation.attempt_id, "model_id": conversation.model_id,
            "model_code": conversation.model_code, "reasoning_effort": conversation.reasoning_effort,
            "request_limit": conversation.request_limit,
            "effective_limit": conversation.request_limit or runtime_settings.TASK_AGENT_MAX_REQUESTS,
        }
        if isinstance(conversation, EmbeddedRoundInference):
            conversation_scope.update(kind="round", audio=conversation.audio, driver_code=conversation.driver_code)
            if _command.supported(RuntimeFeature.MESSENGER_CONTACT_AUTHORITY):
                from app.messenger import native_contact_catalog

                conversation_scope["contact_catalog"] = native_contact_catalog()
        else:
            conversation_scope["kind"] = "deep"
    source_id = None
    if authority is not None and authority.source_id is not None:
        try:
            source_id = UUID(authority.source_id)
        except ValueError:
            pass
    return _payload.dump_json({
        "call_id": call_id,
        "provider_id": provider_id,
        "priority": priority,
        "owner": asdict(owner) if owner is not None else None,
        "authenticated_user": user_id,
        "source_kind": authority.source_kind if authority else None,
        "source_ref": authority.source_id if authority else None,
        "call": {key: getattr(call, key) for key in _fields},
        "capture_request": capture.request if capture is not None else None,
        "task_scope": task,
        "conversation_scope": conversation_scope,
        "subscription": {
            "requester_user_id": authority.requester_user_id if authority else None,
            "messenger_origin": authority.messenger_origin if authority else False,
            "source_id": source_id,
        } if scoped else None,
    })


async def reserve(body: bytes, *, scoped: bool, conversation: ConversationOrigin | None = None) -> Reservation:
    async def decode(process: NativeProcess) -> Reservation:
        reply = await process.receive("settled", "error", "conversation_access", timeout=30)
        access_error: Exception | None = None
        if reply["kind"] == "conversation_access":
            size = reply["size"]
            if conversation is None or type(size) is not int or size < 1:
                raise NativePostgresError("Unexpected Conversation authorization request.")
            proof = await process.reader.readexactly(size)
            try:
                await _check_conversation_access(conversation, proof)
            except Exception as exc:
                access_error = exc
            await process.send({"allowed": access_error is None})
            reply = await process.receive("settled", "error", timeout=30)
        if reply["kind"] == "error":
            raise NativePostgresError(str(reply["message"]))
        return Reservation.decode(reply["outcome"], access_error)

    feature = RuntimeFeature.SCOPED_CALL_ADMISSION if scoped else None
    if conversation is not None:
        feature = RuntimeFeature.CONVERSATION_CALL_ADMISSION
    return await _command.call({"size": len(body)}, decode, body=body, feature=feature)
