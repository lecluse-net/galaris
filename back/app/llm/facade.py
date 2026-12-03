"""Stable cross-domain operations exposed by the LLM domain."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, Literal, TypedDict
from fastapi.responses import JSONResponse, StreamingResponse
from collections.abc import AsyncIterator, Awaitable, Callable, Collection
from contextlib import AbstractContextManager
from datetime import datetime
from pathlib import Path
from uuid import UUID, uuid4
from pydantic import BaseModel, JsonValue
from core.native_runtime import NativeProcess
from .accounting_scope import llm_call_accounting, CallAccounting
from .cost_accounting import CostSummary, CallCost, call_cost, summarize_costs
from .cost_report import task_cost_evidence, costs_by_purpose, correlated_cost_evidence
from .timing import LLMExecutionTiming, LLMProcessingTiming, execution_timing, first_output_timestamp

from . import llm_provider_service
from .dataset_usage import find_dataset_agent_usages as find_dataset_agent_usages
from .provider_facade import (
    ManagedRuntimeCredential,
    ProviderQuota,
    ProviderQuotaWindow,
    managed_runtime_authentication_for,
)
from .resource_discovery import provider_connection, openai_compatible_resources
from .openai_profile import openai_wire_profile as openai_wire_profile
from .provider_wire_profile import (
    chat_loop_profile as chat_loop_profile,
    deepseek_wire_profile as deepseek_wire_profile, endpoint_model_profile as endpoint_model_profile,
    openrouter_wire_profile as openrouter_wire_profile,
)
from .task_fallback import task_execution_fallback as task_execution_fallback
from .portable_responses import (
    PortableResponsesProfile as PortableResponsesProfile,
    portable_responses_profile as portable_responses_profile,
)
from .wire_profile import ChatLoopProfile as ChatLoopProfile, WireModelProfile as WireModelProfile
from .provider_quota import amount_window, quota_number, quota_reset, read_quota_payload
from .subscription_policy import (
    MailSubscriptionAccessError as MailSubscriptionAccessError,
    ensure_subscription_confirmation,
)
from .media_transport import GenerationProvider, media_http, media_json
from .media_facade import SelectedMediaResource, start_media_call, finish_media_call, analyze_input_video as analyze_input_video
from .media_contracts import MediaProviderUnavailable, MediaRequestRejected, VideoFrame, VideoFrameProvider, VideoFrameRole
from .capabilities import AICapability, with_capability, default_modalities
from .handlers import LLMModelInfo
from .provider_catalog import ProviderProfile, resolve_provider_profile
from .provider_facade import (
    ReasoningEffort,
    ImageGenerationResult, NativeImageSize, ProviderTranscriptionError, RealtimeSpeechStream, RealtimeTranscriber,
    SpeechOptions, SpeechResult, TranscriptionResult,
    ProviderResponsesPolicy,
    register_image_generation_provider,
    register_model_metadata,
    register_openai_protocol_adapter,
    register_provider,
    register_provider_quota_reader,
    register_realtime_transcription_provider,
    register_resource_discovery,
    register_responses_policy,
)

if TYPE_CHECKING:
    from app.agent.contracts import AIMessage, AIResult
    from .inference_reader import LegacyTaskCompletion
    from .provider_models import LLM
from .contracts import InferenceEvent, InferenceRequest, TextInferenceRequest, StructuredOutputMode, StructuredOutputSpec, InferenceRead, InferenceCommand, InferenceAction, InferenceRunEvent, DecisionInferenceRequest, InferenceProfileSelection
from .contracts import (
    NativeTurnOpeningError, ProfileFallbackRoute, ProtocolInferenceRequest, TaskProtocolRejection,
    RustConversationAnswerReplay, RustConversationTaskCreation, RustTaskCreationOutcome,
    RustReadReplay as RustReadReplay, RustTaskRead as RustTaskRead,
    TaskObjectiveCandidate as TaskObjectiveCandidate,
    TaskObjectiveEvidence as TaskObjectiveEvidence,
)
from .correlation import conversation_rust_transport as conversation_rust_transport
from .decision_contracts import ChoiceQuestion, DecisionResult, DecisionUnavailable, ProviderDecisionResponse
from .provider_facade import ProviderConnection, ProviderAuthenticationError, register_decision_provider
from .inference_execution import run_decision
from .profile_decisions import run_profile_decision, use_decision_models
from .document_evidence import acquired_document_evidence, document_evidence_revision, document_evidence_access_clause
from .document_contracts import AcquiredDocumentEvidence
from .document_rag import retrieve_prepared_document, DocumentRagResult
from .document_budget import document_input_budget, document_tokens, text_tokens
from .embedded_runtime import EmbeddedRoundInference as EmbeddedRoundInference
from .embedded_runtime import EmbeddedTaskInference as EmbeddedTaskInference
from .embedded_runtime import EmbeddedDeepInference as EmbeddedDeepInference
from .embedded_runtime import EmbeddedInferenceOrigin as EmbeddedInferenceOrigin
from .embedded_runtime import embedded_media_inference as embedded_media_inference


async def embedded_request_available(origin: EmbeddedInferenceOrigin) -> bool:
    from .llm_call_service import embedded_request_available as available

    return await available(origin)


def rust_conversation_read_protocol(llm: LLM, *, comparing: bool) -> Literal["chat", "responses"] | None:
    from .rust_conversation import conversation_read_protocol

    return conversation_read_protocol(llm, comparing=comparing)


def rust_turn_protocol(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    """Resolve the protocol supported by the native Task and reply loops."""
    from .rust_chat import rust_turn_protocol as resolve

    return resolve(llm, binary)


def rust_text_chat_turn_protocol(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    """Resolve the governed ordinary text Chat turn, including its qualified portable lane."""
    from .rust_chat import rust_turn_protocol as resolve

    return resolve(llm, binary, text_chat_mode=True)


def rust_task_turn_protocol(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    """Resolve an admitted Task protocol, including portable Responses history."""
    from .rust_chat import rust_turn_protocol as resolve

    return resolve(llm, binary, task_mode=True)


def rust_task_uses_chat_gateway(llm: LLM, binary: Path) -> bool:
    """Whether this Task's native Chat codec uses the existing gateway HTTP transport."""
    from .rust_chat import uses_configured_chat_gateway

    return uses_configured_chat_gateway(llm, binary)


def rust_text_chat_uses_gateway(llm: LLM, binary: Path) -> bool:
    """Whether an ordinary text round uses the configured gateway with the Rust codec."""
    from .rust_chat import uses_configured_chat_gateway

    return uses_configured_chat_gateway(llm, binary)


def rust_voice_turn_protocol(llm: LLM, binary: Path) -> Literal["chat", "responses"] | None:
    """Resolve the admitted provider protocol for a transcribed Voice turn."""
    if rust_voice_uses_portable_responses(llm, binary):
        return "responses"
    return rust_turn_protocol(llm, binary) or ("chat" if rust_voice_uses_chat_gateway(llm, binary) else None)


def rust_voice_uses_portable_responses(llm: LLM, binary: Path) -> bool:
    """Admit portable transcript history without provider-side IDs or SDK state."""
    catalog = llm.provider.catalog_code
    if (catalog not in {"fireworks", "groq", "huggingface", "mammouth"}
            or rust_text_chat_turn_protocol(llm, binary) != "responses"):
        return False
    if catalog in {"fireworks", "groq"}:
        return True

    # A preset may choose another upstream, and a wire profile with provider
    # reasoning context would require a separately qualified replay contract.
    profile = portable_responses_profile(llm, "high")
    if (llm.resource_type != "model" or profile is None
            or profile.encrypted_reasoning or profile.reasoning_fields):
        return False
    # Keep each router's request contract: Hugging Face omits the store field.
    return profile.store is None if catalog == "huggingface" else profile.store is False


def rust_voice_uses_chat_gateway(llm: LLM, binary: Path) -> bool:
    """Whether the ordinary Voice round uses the host HTTP transport with the Rust codec."""
    from .rust_chat import uses_configured_voice_chat_gateway

    return uses_configured_voice_chat_gateway(llm, binary)


def rust_task_protocol_fallback_statuses(llm: LLM, binary: Path) -> tuple[int, ...]:
    from .rust_chat import task_protocol_fallback_statuses

    return task_protocol_fallback_statuses(llm, binary)


async def read_task_protocol_rejection(
    key: UUID, origin: EmbeddedTaskInference, statuses: tuple[int, ...],
    *, model: tuple[int, str] | None = None, route: ProfileFallbackRoute | None = None,
) -> TaskProtocolRejection | None:
    from .protocol_inference import read_task_protocol_rejection as read

    return await read(key, origin, statuses, model=model, route=route)


def rust_openai_stateless(llm: LLM) -> bool:
    from .rust_chat import uses_openai_stateless_responses

    return uses_openai_stateless_responses(llm)


async def relay_native_turn(
    process: NativeProcess, request: ProtocolInferenceRequest, *, inference_id: UUID,
    replay: bool, on_text: Callable[[str], Awaitable[None]],
    on_reasoning: Callable[[str, str], Awaitable[None]] | None = None,
    on_opened: Callable[[], Awaitable[None]] | None = None,
) -> AIResult:
    """Deliver a newly admitted or exactly matched journal stream to a Rust loop."""
    from core.database import release_db_transaction
    from .protocol_inference import read_completed_protocol_stream
    from .rust_responses import infer_native_stream, relay_responses

    if not replay:
        return await infer_native_stream(
            process, request, inference_id=inference_id, on_text=on_text, on_reasoning=on_reasoning,
            on_opened=on_opened,
        )
    await release_db_transaction()
    result, stream = await read_completed_protocol_stream(inference_id, request)
    if on_opened is not None:
        await on_opened()
    await relay_responses(process, stream, on_text=on_text, on_reasoning=on_reasoning)
    return result


def native_fallback_protocol_available(llm: LLM, binary: Path, protocol: Literal["chat", "responses"]) -> bool:
    """Change physical providers without changing the open loop's history format."""
    from .resource_discovery import responses_policy_for_model
    from .rust_chat import uses_bridged_responses

    if protocol != "responses" and (rust_openai_stateless(llm) or uses_bridged_responses(llm)):
        return False
    return rust_turn_protocol(llm, binary) is not None and (
        protocol == "chat" or responses_policy_for_model(llm) is not None
    )


def voice_cross_protocol_fallback_available(primary: LLM, secondary: LLM, binary: Path) -> bool:
    """Qualify exactly the native Voice Chat-to-stateless-Responses pair."""
    from core.native_runtime import RuntimeFeature, runtime_supports

    return (
        runtime_supports(binary, RuntimeFeature.VOICE_SECONDARY_PROTOCOL_FALLBACK)
        and primary.provider.catalog_code == "deepseek" and rust_turn_protocol(primary, binary) == "chat"
        and secondary.provider.catalog_code == "openai-api" and secondary.provider.is_active
        and rust_openai_stateless(secondary) and rust_turn_protocol(secondary, binary) == "responses"
    )


def voice_bound_profile_fallback_available(
    primary: LLM, secondary: LLM, binary: Path, protocol: Literal["chat", "responses"],
) -> bool:
    """Qualify same-protocol Voice pairs with a first-submission fence."""
    from core.native_runtime import RuntimeFeature, runtime_supports

    if not runtime_supports(binary, RuntimeFeature.VOICE_SECONDARY_PROTOCOL_FALLBACK) or not secondary.provider.is_active:
        return False
    if protocol == "responses":
        return (primary.provider.catalog_code in {"fireworks", "groq"}
                and rust_voice_uses_portable_responses(primary, binary) and secondary.provider.catalog_code == "openai-api"
                and rust_openai_stateless(secondary) and rust_turn_protocol(secondary, binary) == "responses")
    return (
        rust_voice_uses_chat_gateway(primary, binary) and secondary.provider.catalog_code == "deepseek"
        and secondary.provider.provider_type == "openai_compatible" and not secondary.is_subscription
        and rust_turn_protocol(secondary, binary) == "chat"
    )


def native_turn_fallback_reason(error: NativeTurnOpeningError, secondary: LLM) -> str | None:
    """A failure after publishing stream headers cannot switch the native codec."""
    from .profile_route import provider_failure_allows_fallback, profile_fallback_reason
    from .subscription_policy import allows_automatic_subscription_fallback

    if provider_failure_allows_fallback(
        error.failure, allow_subscription_fallback=allows_automatic_subscription_fallback(secondary),
    ):
        return profile_fallback_reason(error.failure)
    return None


async def receive_reply_projection(process: NativeProcess) -> tuple[str, str | None]:
    from .rust_wire import receive_reply_projection as receive

    return await receive(process)


async def negotiate_native_inference(
    process: NativeProcess, inference_id: UUID | None, *, tail: bool = False, new_lease: bool = False,
    tool_receipts: bool = False, bound_slot: bool = False,
) -> Literal["start", "replay"]:
    """Project durable provider evidence into the Rust loop before it reads SSE."""
    from app.agent import HarnessCheckpointError
    from .inference_reader import replay_state

    provider_state = "new" if inference_id is None else await replay_state(inference_id)
    evidence: dict[str, object] = {"kind": "inference-slot", "provider_state": provider_state}
    if not bound_slot:
        evidence.update(tail=tail, new_lease=new_lease, tool_receipts=tool_receipts)
    await process.send(evidence)
    response = await process.receive("inference-admission")
    decision = response["decision"]
    if decision == "start":
        return "start"
    if decision == "replay":
        return "replay"
    raise HarnessCheckpointError("The saved Rust inference has no recoverable provider operation.")


async def run_rust_conversation_read(
    origin: EmbeddedRoundInference, *, prompt: str, instructions: str, task_uris: list[str],
    history: list[dict[str, JsonValue]], replay: list[dict[str, JsonValue]] | None,
    answer_replay: RustConversationAnswerReplay | None,
    on_read: Callable[[str, str, list[dict[str, JsonValue]] | None, AIResult | None], Awaitable[str]],
    before_final: Callable[[UUID], Awaitable[None]],
    on_text: Callable[[str], Awaitable[None]],
    protocol: Literal["chat", "responses"] = "responses",
    openai_responses: bool = False,
) -> AIResult:
    from .rust_conversation import run_conversation_tool

    result = await run_conversation_tool(
        origin, prompt=prompt, instructions=instructions, task_uris=task_uris, history=history,
        replay=replay, answer_replay=answer_replay, on_read=on_read, before_final=before_final, on_text=on_text,
        protocol=protocol, openai_responses=openai_responses,
    )
    assert not isinstance(result, RustTaskCreationOutcome)
    return result


def rust_conversation_creation_available(llm: LLM) -> bool:
    from .rust_conversation import conversation_creation_available

    return conversation_creation_available(llm)


async def run_rust_conversation_creation(
    origin: EmbeddedRoundInference, *, prompt: str, instructions: str,
    history: list[dict[str, JsonValue]], replay: list[dict[str, JsonValue]] | None,
    creation: RustConversationTaskCreation,
) -> RustTaskCreationOutcome:
    from .rust_conversation import run_conversation_tool

    result = await run_conversation_tool(
        origin, prompt=prompt, instructions=instructions, history=history, replay=replay, creation=creation,
    )
    assert isinstance(result, RustTaskCreationOutcome)
    return result


def rust_task_objective_available(llm: LLM) -> bool:
    from .rust_task_objective import task_objective_available

    return task_objective_available(llm)


async def run_rust_task_objective(
    origin: EmbeddedRoundInference, llm: LLM, *, prompt: str, instructions: str,
    reasoning_effort: ReasoningEffort | None, schema: dict[str, JsonValue], evidence: TaskObjectiveEvidence,
    project: Callable[[object], TaskObjectiveCandidate | None],
) -> tuple[dict[str, JsonValue], float]:
    from .rust_task_objective import run_task_objective

    return await run_task_objective(
        origin, llm, prompt=prompt, instructions=instructions, reasoning_effort=reasoning_effort,
        schema=schema, evidence=evidence, project=project,
    )


async def proxy_chat_completion(body: dict[str, Any], **options: Any) -> JSONResponse | StreamingResponse:
    from .protocol_inference import proxy_chat_completion as proxy
    return await proxy(body, **options)


async def start_inference(request: InferenceRequest, *, inference_id: UUID | None = None) -> UUID:
    from .inference_execution import submit
    return await submit(request, inference_id=inference_id)


async def prepare_inference(
    request: InferenceRequest, *, inference_id: UUID | None = None,
    profile_selection: InferenceProfileSelection | None = None,
) -> UUID:
    """Admit and freeze an immutable request without scheduling a provider call."""
    from .inference_execution import submit
    return await submit(request, inference_id=inference_id, prepared=True, profile_selection=profile_selection)


class ProfileOption(TypedDict):
    id: int
    label: str


class ProfileOptions(TypedDict):
    profiles: list[ProfileOption]
    current_profile_id: int | None
    default_fallback_profile_id: int | None


async def list_profile_options() -> ProfileOptions:
    """List profile names and inherited defaults for profile selectors."""
    from . import profile_service

    profiles = await profile_service.list_profiles()
    return ProfileOptions(
        profiles=[ProfileOption(id=profile.id, label=profile.label) for profile in profiles],
        current_profile_id=await profile_service.get_current_profile_id(),
        default_fallback_profile_id=next((profile.id for profile in profiles if profile.is_default_fallback), None),
    )


async def import_document_analysis(
    analysis_id: UUID, *, agent_id: int, task_id: UUID | None,
    input_data: dict[str, Any], checkpoint: dict[str, Any],
    status: str, output: dict[str, Any] | None, error: dict[str, Any] | None,
    dispatch: dict[str, Any], idempotency_key: str | None,
) -> None:
    """DbAdmin cutover port; retain paid inference identities and existing results."""
    from sqlalchemy import select
    from sqlalchemy.dialects.postgresql import insert
    from core.database import get_db
    from .models import LLMDocumentAnalysis, LLMInference, LLMCall

    db = get_db()
    inferences = list(await db.scalars(select(LLMInference).where(
        LLMInference.request["process_run_id"].astext == str(analysis_id),
    )))
    authority = dict(inferences[0].authority) if inferences else {}
    await db.execute(insert(LLMDocumentAnalysis).values(
        id=analysis_id, agent_id=agent_id, task_id=task_id, input=input_data,
        checkpoint=checkpoint, status=status, output=output, error=error,
        dispatch=dispatch, idempotency_key=idempotency_key, authority=authority,
    ).on_conflict_do_nothing(index_elements=[LLMDocumentAnalysis.id]))
    for inference in inferences:
        inference.request = {**inference.request, "process_run_id": None, "purpose": "document.analysis"}
    from sqlalchemy import update
    await db.execute(update(LLMCall).where(LLMCall.process_run_id == analysis_id)
        .values(process_run_id=None, purpose="document.analysis"))


async def read_inference(inference_id: UUID) -> InferenceRead:
    from .inference_execution import read
    return await read(inference_id)


async def has_detached_mistral_task_call(origin: EmbeddedTaskInference) -> bool:
    """Check the original physical provider, not the current provider configuration."""
    from .inference_reader import has_detached_mistral_task_call as has_call
    return await has_call(origin)


class LegacyTaskTextHistory(TypedDict):
    messages: tuple[dict[str, JsonValue], dict[str, JsonValue]]
    rendered: tuple[str, str]


async def read_legacy_task_completion(
    origin: EmbeddedTaskInference, *, document_png: bool = False, document_png_group: bool = False, task_read: bool = False,
    document_task_read: bool = False, document_page_task_read: bool = False, detached_text: bool = False,
    task_text_history: LegacyTaskTextHistory | None = None,
    sequential_task_reads: bool = False,
) -> LegacyTaskCompletion | None:
    """Recover a provable legacy Task reply without sending a provider request."""
    from .inference_reader import legacy_task_completion
    return await legacy_task_completion(
        origin, document_png=document_png, document_png_group=document_png_group, task_read=task_read,
        document_task_read=document_task_read, document_page_task_read=document_page_task_read, detached_text=detached_text,
        task_text_history=task_text_history, sequential_task_reads=sequential_task_reads,
    )


class LegacyChatTaskRead(TypedDict):
    task_uri: str
    provider_response_id: str
    item_id: str | None
    call_id: str
    started_at: datetime
    finished_at: datetime
    result: dict[str, JsonValue]


async def read_legacy_chat_reply(
    round_id: UUID, agent_id: int, requester: int, *, started: datetime, finished: datetime,
    prompt: str, model: str, provider_response_id: str, item_id: str | None, text: str, prior_text: tuple[str, ...] = (),
    task_read: LegacyChatTaskRead | None = None,
    task_read_sequence: tuple[LegacyChatTaskRead, LegacyChatTaskRead] | None = None,
) -> AIResult | None:
    """Read an original completed exchange without opening a provider connection."""
    from .legacy_chat_reply import read_legacy_chat_reply as read

    return await read(round_id, agent_id, requester, started=started, finished=finished,
        prompt=prompt, model=model, provider_response_id=provider_response_id, item_id=item_id, text=text,
        prior_text=prior_text, task_read=task_read, task_read_sequence=task_read_sequence)


async def control_inference(inference_id: UUID, action: InferenceAction, *, command_id: UUID | None = None, expected_revision: int | None = None) -> InferenceCommand:
    from .inference_execution import command
    return await command(inference_id, action, command_id or uuid4(), expected_revision=expected_revision)


async def stream_inference(inference_id: UUID, *, attempt_id: UUID | None = None,
                           after_sequence: int = 0) -> AsyncIterator[InferenceRunEvent]:
    from contextlib import aclosing
    from .inference_execution import events
    async with aclosing(events(inference_id, attempt_id=attempt_id, after_sequence=after_sequence)) as stream:
        async for event in stream:
            yield event


async def start_inference_worker() -> None:
    from .inference_execution import start
    await start()


async def stop_inference_worker() -> None:
    from .inference_execution import stop
    await stop()


def inference_worker_running() -> bool:
    from .inference_execution import is_running
    return is_running()


def record_text_inferences(*, durable: bool = False) -> AbstractContextManager[None]:
    """Enable the journal for an existing text consumer without changing its API."""
    from .inference_facade import record_text_inferences as record

    return record(durable=durable)


def register_inference_output[T: BaseModel](
    key: str, output_type: type[T], *, validator: Callable[[T], T] | None = None,
    validator_factory: Callable[[dict[str, JsonValue]], Callable[[T], T]] | None = None,
) -> None:
    from .output_registry import register

    register(key, output_type, validator=validator, validator_factory=validator_factory)


def inference_output_spec(
    key: str, *, mode: StructuredOutputMode = "tool",
    context: dict[str, JsonValue] | None = None,
) -> StructuredOutputSpec:
    from .output_registry import specification

    return specification(key, mode=mode, context=context)


def record_structured_inferences() -> AbstractContextManager[None]:
    from .inference_facade import record_structured_inferences as record

    return record()


def rust_planning_available(llm: LLM) -> bool:
    from .rust_structured import planning_available

    return planning_available(llm)


async def run_text_inference(
    request: TextInferenceRequest, *,
    on_event: Callable[[InferenceEvent], Awaitable[None]] | None = None,
) -> AIResult:
    from .inference_facade import run_text_inference as run

    return await run(request, on_event=on_event)


async def run_rust_task_text(
    origin: EmbeddedTaskInference, *, prompt: str, system_prompt: str, binary: Path,
    read_tool: RustTaskRead | None = None,
    replay: RustReadReplay | None = None,
    on_message: Callable[[AIMessage], Awaitable[None]] | None = None,
) -> AIResult | None:
    from .rust_chat import run_rust_task_text as run

    return await run(
        origin, prompt=prompt, system_prompt=system_prompt, binary=binary, read_tool=read_tool, replay=replay,
        on_message=on_message,
    )


async def read_inference_events(
    call_id: UUID, *, after_sequence: int = 0, limit: int = 500,
    agent_ids: Collection[int] | None = None,
) -> list[InferenceEvent]:
    from .inference_facade import read_inference_events as read

    return await read(call_id, after_sequence=after_sequence, limit=limit, agent_ids=agent_ids)


async def read_inference_result(
    call_id: UUID, *, agent_ids: Collection[int] | None = None,
) -> AIResult | None:
    from .inference_facade import read_inference_result as read

    return await read(call_id, agent_ids=agent_ids)


class AgentRunUsage(TypedDict):
    """Gateway accounting for every persisted model call in one agent run."""

    input_tokens: int
    output_tokens: int
    cache_read_tokens: int
    cache_write_tokens: int
    reasoning_tokens: int
    requests: int
    tool_calls: int
    cost: float
    inference_cost: float
    token_quality: Literal["exact", "estimated", "partial", "unknown"]
    cost_quality: Literal["exact", "estimated", "partial", "unknown"]


async def task_processing_timings(task_ids: tuple[UUID, ...]) -> dict[UUID, list[LLMProcessingTiming]]:
    """Recover actual provider intervals, never transaction timestamps or prompts.

    Historical objective calls predate their Task. Attribute them only when the
    round has exactly one linked Task, so multiple admissions cannot be confused.
    """
    from sqlalchemy import func, select
    from core.database import get_db
    from app.conversation import ConversationTaskLink
    from .models import LLMCall
    from .purposes import LLMCallPurpose

    result: dict[UUID, list[LLMProcessingTiming]] = {task_id: [] for task_id in task_ids}
    columns = (LLMCall.id, LLMCall.purpose, LLMCall.started_at, LLMCall.completed_at, LLMCall.duration,
               first_output_timestamp(), LLMCall.fallback_reason.startswith(f"{MailSubscriptionAccessError.__name__}:"))
    calls = (await get_db().execute(select(LLMCall.task_id, *columns)
             .where(LLMCall.task_id.in_(task_ids)).order_by(LLMCall.started_at)
             .execution_options(include_historized=True))).all()
    candidate_rounds = select(ConversationTaskLink.round_id).where(ConversationTaskLink.task_id.in_(task_ids))
    unique_rounds = (select(ConversationTaskLink.round_id)
                     .where(ConversationTaskLink.round_id.in_(candidate_rounds))
                     .group_by(ConversationTaskLink.round_id)
                     .having(func.count(func.distinct(ConversationTaskLink.task_id)) == 1))
    preparations = (await get_db().execute(
        select(ConversationTaskLink.task_id, *columns)
        .join(LLMCall, LLMCall.conversation_round_id == ConversationTaskLink.round_id)
        .where(ConversationTaskLink.task_id.in_(task_ids),
               ConversationTaskLink.round_id.in_(unique_rounds),
               LLMCall.task_id.is_(None),
               LLMCall.purpose == LLMCallPurpose.CONVERSATION_TASK_OBJECTIVE.value)
        .distinct()
        .execution_options(include_historized=True)
    )).all()
    for task_id, call_id, purpose, started, completed, duration, first_output, mail_fallback in (*calls, *preparations):
        result[task_id].append(LLMProcessingTiming(call_id=call_id, purpose=purpose,
            started_at=started, completed_at=completed, seconds=max(0.0, float(duration)),
            first_output_at=first_output, mail_subscription_fallback=bool(mail_fallback)))
    for intervals in result.values():
        intervals.sort(key=lambda interval: interval.started_at)
    return result


async def conversation_execution_timing(round_id: UUID, *, agent_id: int) -> LLMExecutionTiming:
    """Read timing evidence for an already-authorized conversation, without prompts."""
    from sqlalchemy import select
    from core.database import get_db
    from .models import LLMCall

    rows = (await get_db().execute(select(
        LLMCall.id, LLMCall.purpose, LLMCall.started_at, LLMCall.completed_at,
        LLMCall.duration, first_output_timestamp(),
    ).where(LLMCall.conversation_round_id == round_id, LLMCall.agent_id == agent_id,
            LLMCall.task_id.is_(None)).execution_options(include_historized=True))).all()
    return execution_timing([LLMProcessingTiming(call_id=call_id, purpose=purpose,
        started_at=start, completed_at=end, seconds=duration, first_output_at=output)
        for call_id, purpose, start, end, duration, output in rows])


async def aggregate_task_lineage_usage(task_ids: tuple[UUID, ...]) -> tuple[int, float]:
    """Read accounting once per call, without loading prompts or counting parent totals twice."""
    from sqlalchemy import func, select
    from core.database import get_db
    from .models import LLMCall

    row = (await get_db().execute(select(
        func.coalesce(func.sum(LLMCall.total_tokens), 0),
        func.coalesce(func.sum(LLMCall.cost), 0.0),
    ).where(LLMCall.task_id.in_(task_ids)).execution_options(include_historized=True))).one()
    return max(0, int(row[0])), max(0.0, float(row[1]))


async def aggregate_agent_run_usage(
    agent_run_id: UUID,
    *,
    agent_id: int | None = None,
    correlation_ref: str | None = None,
) -> AgentRunUsage:
    """Aggregate the authoritative ``LLMCall`` accounting for one logical run.

    The optional agent guard is used by managed-runtime HTTP consumers. Internal
    Harness drivers pass the frozen agent identity from their run envelope and
    may restrict accounting to a single attempt of a persistent logical run.
    """

    from sqlalchemy import select
    from sqlalchemy.orm import load_only
    from core.database import get_db
    from .models import LLMCall

    fields = ("id", "agent_id", "status", "input_tokens", "output_tokens", "cache_read_tokens",
              "cache_write_tokens", "reasoning_tokens", "tool_calls", "cost", "inference_cost",
              "cost_estimated", "is_subscription", "usage", "purpose")
    scope = select(LLMCall).where(LLMCall.agent_run_id == agent_run_id)
    if correlation_ref is not None:
        scope = scope.where(LLMCall.correlation_ref == correlation_ref)
    calls = list(await get_db().scalars(scope
        .execution_options(include_historized=True)
        .options(load_only(*(getattr(LLMCall, name) for name in fields), raiseload=True))))
    if agent_id is not None and any(call.agent_id != agent_id for call in calls):
        raise PermissionError("The agent run belongs to another runtime.")
    completed = bool(calls) and all(
        str(call.status or "").lower() == "completed" for call in calls
    )
    accounting = summarize_costs(call_cost(call_id=call.id, cost=call.cost,
        inference_cost=call.inference_cost, cost_estimated=call.cost_estimated,
        is_subscription=call.is_subscription, status=call.status, usage=call.usage, purpose=call.purpose)
        for call in calls)
    return {
        "input_tokens": sum(max(0, int(call.input_tokens or 0)) for call in calls),
        "output_tokens": sum(max(0, int(call.output_tokens or 0)) for call in calls),
        "cache_read_tokens": sum(
            max(0, int(call.cache_read_tokens or 0)) for call in calls
        ),
        "cache_write_tokens": sum(
            max(0, int(call.cache_write_tokens or 0)) for call in calls
        ),
        "reasoning_tokens": sum(
            max(0, int(call.reasoning_tokens or 0)) for call in calls
        ),
        "requests": len(calls),
        "tool_calls": sum(len(call.tool_calls or []) for call in calls),
        "cost": sum(max(0.0, float(call.cost or 0.0)) for call in calls),
        "inference_cost": sum(
            max(0.0, float(call.inference_cost or 0.0)) for call in calls
        ),
        "token_quality": (
            "exact" if completed else "partial" if calls else "unknown"
        ),
        "cost_quality": accounting.quality,
    }


async def get_managed_runtime_credential(
    catalog_code: str,
) -> ManagedRuntimeCredential:
    """Resolve a fresh secret from one configured catalog provider.

    Refresh-token ownership remains in the provider bridge. Callers receive only
    the short-lived credential required by their isolated runtime.
    """

    provider = await llm_provider_service.get_provider_by_catalog_code(catalog_code)
    if provider is None:
        raise LookupError(
            f"The {catalog_code!r} provider is not configured in Galaris."
        )
    if not provider.is_active:
        raise RuntimeError(f"The {provider.name!r} provider is inactive.")
    await ensure_subscription_confirmation(provider)
    connection = provider_connection(
        provider,
        llm_provider_service.decrypt_api_key(provider.api_key),
    )
    authentication = managed_runtime_authentication_for(connection)
    if authentication is None:
        raise RuntimeError(
            f"The {provider.name!r} provider cannot authenticate a managed runtime."
        )
    return await authentication.get_runtime_credential(provider.id)


__all__ = [
    "ImageGenerationResult", "NativeImageSize", "ProviderTranscriptionError", "RealtimeSpeechStream", "RealtimeTranscriber",
    "register_realtime_transcription_provider",
    "SpeechOptions", "SpeechResult", "TranscriptionResult", "default_modalities", "openai_compatible_resources",
    'retrieve_prepared_document', 'DocumentRagResult',
    'document_input_budget', 'document_tokens', 'text_tokens',
    "acquired_document_evidence", "document_evidence_revision", "document_evidence_access_clause", "AcquiredDocumentEvidence",
    "register_provider_quota_reader",
    "amount_window", "quota_number", "quota_reset", "read_quota_payload",
    "ProviderQuota", "ProviderQuotaWindow",
    "ChoiceQuestion", "DecisionResult", "DecisionInferenceRequest", "run_decision", "run_profile_decision", "use_decision_models",
    "DecisionUnavailable", "ProviderDecisionResponse", "ProviderConnection",
    "ProviderAuthenticationError", "register_decision_provider",
    "register_inference_output", "inference_output_spec", "record_structured_inferences", "rust_planning_available",
    "start_inference", "prepare_inference", "read_inference", "read_legacy_task_completion", "read_legacy_chat_reply",
    "has_detached_mistral_task_call", "LegacyTaskTextHistory",
    "control_inference", "stream_inference",
    "import_document_analysis",
    "start_inference_worker", "stop_inference_worker", "inference_worker_running",
    "record_text_inferences", "run_text_inference", "read_inference_events", "read_inference_result", "relay_native_turn",
    "rust_turn_protocol", "rust_text_chat_turn_protocol", "rust_task_turn_protocol",
    "rust_text_chat_uses_gateway", "rust_voice_turn_protocol", "rust_voice_uses_chat_gateway",
    "rust_voice_uses_portable_responses",
    "voice_bound_profile_fallback_available",
    "rust_task_uses_chat_gateway", "rust_openai_stateless",
    "rust_task_protocol_fallback_statuses", "read_task_protocol_rejection",
    "chat_loop_profile", "ChatLoopProfile",
    "portable_responses_profile", "PortableResponsesProfile", "task_execution_fallback",
    "LLMProcessingTiming", "task_processing_timings", "LLMExecutionTiming", "execution_timing", "conversation_execution_timing",
    "llm_call_accounting",
    "CallAccounting", "CostSummary", "CallCost", "call_cost", "summarize_costs",
    "task_cost_evidence", "costs_by_purpose",
    "correlated_cost_evidence",
    "ProviderResponsesPolicy", "WireModelProfile", "openai_wire_profile", "register_image_generation_provider", "register_model_metadata",
    "register_openai_protocol_adapter", "register_responses_policy",
    "AICapability", "with_capability", "LLMModelInfo", "ProviderProfile", "register_provider", "register_resource_discovery",
    "GenerationProvider", "media_http", "media_json", "SelectedMediaResource", "start_media_call", "finish_media_call",
    "MediaProviderUnavailable", "MediaRequestRejected",
    "VideoFrame", "VideoFrameProvider", "VideoFrameRole",
    "AgentRunUsage",
    "aggregate_agent_run_usage",
    "get_managed_runtime_credential",
    "image_generation_configuration_ready",
]


async def image_generation_configuration_ready(model_id: int) -> bool:
    """Check local image configuration, without probing or exposing provider credentials."""
    from . import llm_service

    resource = await llm_service.get_llm(model_id, fresh=True)
    if resource is None or not resource.output_image or not resource.provider.is_active:
        return False
    provider = resource.provider
    profile = resolve_provider_profile(catalog_code=provider.catalog_code, base_url=provider.base_url)
    if profile is not None:
        if profile.api_key_required and not provider.api_key:
            return False
        if profile.auth_type == "oauth_device" and not provider.oauth_credentials:
            return False
    return True
