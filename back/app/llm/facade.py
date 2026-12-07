"""Stable cross-domain operations exposed by the LLM domain."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, Literal, TypedDict
from fastapi.responses import JSONResponse, StreamingResponse
from collections.abc import AsyncIterator, Awaitable, Callable, Collection
from contextlib import AbstractContextManager
from uuid import UUID, uuid4
from pydantic import BaseModel, JsonValue
from .accounting_scope import llm_call_accounting, CallAccounting
from .cost_accounting import CostSummary, CallCost, call_cost, summarize_costs
from .cost_report import work_cost_evidence, costs_by_purpose, correlated_cost_evidence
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
    from app.agent.contracts import AIResult
from .contracts import InferenceEvent, InferenceRequest, TextInferenceRequest, StructuredOutputSpec, InferenceRead, InferenceCommand, InferenceAction, InferenceRunEvent, DecisionInferenceRequest, InferenceProfileSelection
from .decision_contracts import ChoiceQuestion, DecisionResult, DecisionUnavailable, ProviderDecisionResponse
from .provider_facade import ProviderConnection, ProviderAuthenticationError, register_decision_provider
from .inference_execution import run_decision
from .profile_decisions import run_profile_decision, use_decision_models
from .document_evidence import acquired_document_evidence, document_evidence_revision, document_evidence_access_clause
from .document_contracts import AcquiredDocumentEvidence
from .document_rag import retrieve_prepared_document, DocumentRagResult
from .document_budget import document_input_budget, document_tokens, text_tokens
from .embedded_runtime import EmbeddedRoundInference as EmbeddedRoundInference
from .embedded_runtime import EmbeddedWorkInference as EmbeddedWorkInference
from .embedded_runtime import EmbeddedDeepInference as EmbeddedDeepInference
from .embedded_runtime import EmbeddedInferenceOrigin as EmbeddedInferenceOrigin
from .embedded_runtime import embedded_media_inference as embedded_media_inference


async def embedded_request_available(origin: EmbeddedInferenceOrigin) -> bool:
    from .llm_call_service import embedded_request_available as available

    return await available(origin)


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
    analysis_id: UUID, *, agent_id: int, work_id: UUID | None,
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
        id=analysis_id, agent_id=agent_id, work_id=work_id, input=input_data,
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
    key: str, *, mode: Literal["tool", "prompted"] = "tool",
    context: dict[str, JsonValue] | None = None,
) -> StructuredOutputSpec:
    from .output_registry import specification

    return specification(key, mode=mode, context=context)


def record_structured_inferences() -> AbstractContextManager[None]:
    from .inference_facade import record_structured_inferences as record

    return record()


async def run_text_inference(
    request: TextInferenceRequest, *,
    on_event: Callable[[InferenceEvent], Awaitable[None]] | None = None,
) -> AIResult:
    from .inference_facade import run_text_inference as run

    return await run(request, on_event=on_event)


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


async def work_processing_timings(work_ids: tuple[UUID, ...]) -> dict[UUID, list[LLMProcessingTiming]]:
    """Recover actual provider intervals, never transaction timestamps or prompts.

    Historical objective calls predate their Work. Attribute them only when the
    round has exactly one linked Work, so multiple admissions cannot be confused.
    """
    from sqlalchemy import func, select
    from core.database import get_db
    from app.conversation import ConversationWorkLink
    from .models import LLMCall
    from .purposes import LLMCallPurpose

    result: dict[UUID, list[LLMProcessingTiming]] = {work_id: [] for work_id in work_ids}
    columns = (LLMCall.id, LLMCall.purpose, LLMCall.started_at, LLMCall.completed_at, LLMCall.duration,
               first_output_timestamp(), LLMCall.fallback_reason.startswith(f"{MailSubscriptionAccessError.__name__}:"))
    calls = (await get_db().execute(select(LLMCall.work_id, *columns)
             .where(LLMCall.work_id.in_(work_ids)).order_by(LLMCall.started_at)
             .execution_options(include_historized=True))).all()
    candidate_rounds = select(ConversationWorkLink.round_id).where(ConversationWorkLink.work_id.in_(work_ids))
    unique_rounds = (select(ConversationWorkLink.round_id)
                     .where(ConversationWorkLink.round_id.in_(candidate_rounds))
                     .group_by(ConversationWorkLink.round_id)
                     .having(func.count(func.distinct(ConversationWorkLink.work_id)) == 1))
    preparations = (await get_db().execute(
        select(ConversationWorkLink.work_id, *columns)
        .join(LLMCall, LLMCall.conversation_round_id == ConversationWorkLink.round_id)
        .where(ConversationWorkLink.work_id.in_(work_ids),
               ConversationWorkLink.round_id.in_(unique_rounds),
               LLMCall.work_id.is_(None),
               LLMCall.purpose == LLMCallPurpose.CONVERSATION_WORK_OBJECTIVE.value)
        .distinct()
        .execution_options(include_historized=True)
    )).all()
    for work_id, call_id, purpose, started, completed, duration, first_output, mail_fallback in (*calls, *preparations):
        result[work_id].append(LLMProcessingTiming(call_id=call_id, purpose=purpose,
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
            LLMCall.work_id.is_(None)).execution_options(include_historized=True))).all()
    return execution_timing([LLMProcessingTiming(call_id=call_id, purpose=purpose,
        started_at=start, completed_at=end, seconds=duration, first_output_at=output)
        for call_id, purpose, start, end, duration, output in rows])


async def aggregate_work_lineage_usage(work_ids: tuple[UUID, ...]) -> tuple[int, float]:
    """Read accounting once per call, without loading prompts or counting parent totals twice."""
    from sqlalchemy import func, select
    from core.database import get_db
    from .models import LLMCall

    row = (await get_db().execute(select(
        func.coalesce(func.sum(LLMCall.total_tokens), 0),
        func.coalesce(func.sum(LLMCall.cost), 0.0),
    ).where(LLMCall.work_id.in_(work_ids)).execution_options(include_historized=True))).one()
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

    from .subscription_policy import CHATGPT_CATALOG_CODE, resolve_subscription_requester

    requester = await resolve_subscription_requester(work_id=None) if catalog_code == CHATGPT_CATALOG_CODE else None
    provider = await llm_provider_service.get_provider_by_catalog_code(catalog_code, user_id=requester)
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
    "register_inference_output", "inference_output_spec", "record_structured_inferences",
    "start_inference", "prepare_inference", "read_inference", "control_inference", "stream_inference",
    "import_document_analysis",
    "start_inference_worker", "stop_inference_worker", "inference_worker_running",
    "record_text_inferences", "run_text_inference", "read_inference_events", "read_inference_result",
    "LLMProcessingTiming", "work_processing_timings", "LLMExecutionTiming", "execution_timing", "conversation_execution_timing",
    "llm_call_accounting",
    "CallAccounting", "CostSummary", "CallCost", "call_cost", "summarize_costs",
    "work_cost_evidence", "costs_by_purpose",
    "correlated_cost_evidence",
    "ProviderResponsesPolicy", "register_image_generation_provider", "register_model_metadata",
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
