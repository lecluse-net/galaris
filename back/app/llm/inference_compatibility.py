"""Use the current wire renderer for compatible, unsent historical work."""

from uuid import UUID

from httpx import InvalidURL, URL

from .contracts import InferenceRead, InferenceRequest, StructuredInferenceRequest, TextInferenceRequest
from .model_usages import DISPATCHER, PLANNER
from .provider_models import LLM
from .purposes import LLMCallPurpose

_PROCESS_OUTPUTS = frozenset({
    "galaris.process.binary-answer/v1",
    "galaris.process.task-answer/v1",
})
_TASK_DISPATCH_OUTPUT = "galaris.dispatcher.active/v5"


def _initial_unsent_attempt(snapshot: InferenceRead, attempt_id: UUID) -> bool:
    if snapshot.replay_of_id is not None or len(snapshot.attempts) != 1:
        return False
    attempt = snapshot.attempts[0]
    return (attempt.id == attempt_id and attempt.number == 1 and attempt.status == "running"
            and not attempt.call_ids and attempt.result is None)


def execution_request(snapshot: InferenceRead, attempt_id: UUID) -> InferenceRequest:
    """Keep the original request and authority immutable while executing its first attempt."""
    request = snapshot.request
    if not _initial_unsent_attempt(snapshot, attempt_id):
        return request
    if isinstance(request, TextInferenceRequest):
        if not request.rust_text_wire:
            from .rust_text import text_wire_available

            if text_wire_available(request.parameters):
                return request.model_copy(update={"rust_text_wire": True})
        return request
    if (
        not isinstance(request, StructuredInferenceRequest)
        or request.purpose != LLMCallPurpose.PROCESS_EXEC
        or request.process_run_id is None
        or request.correlation_ref is None
        or not request.correlation_ref.startswith("process-attempt:")
        or request.output.contract not in _PROCESS_OUTPUTS
        or request.output.mode != "tool"
        or not request.profile_fallback_resolved
        or request.rust_generic_output
        or request.rust_structured_wire
        or request.rust_dispatch
        or request.rust_planner
    ):
        return request
    from .rust_structured_provider import generic_output_available

    return request.model_copy(update={"rust_generic_output": True}) if generic_output_available(request) else request


def _plain_openai_route(request: StructuredInferenceRequest, model: LLM) -> bool:
    # OpenAI's policy can describe reasoning replay for other models, but
    # none of it applies to this qualified stateless model.
    if model.llm_name != "gpt-4o-mini" or request.reasoning_effort not in {None, "none"}:
        return False
    try:
        url = URL(model.provider.base_url)
    except InvalidURL:
        return False
    if (url.raw_path.rstrip(b"/") != b"/v1" or url.userinfo or url.query or url.fragment
            or not ((url.scheme == "https" and url.host == "api.openai.com" and url.port is None)
                    or (url.scheme == "http" and url.host in {"127.0.0.1", "::1"}))):
        return False

    from core.native_runtime import RuntimeFeature, runtime_binary
    from .resource_discovery import responses_policy_for_model

    policy = responses_policy_for_model(model)
    if (policy is None or policy.store is not False or policy.chat_fallback_statuses
            or policy.native_model_profile is None or runtime_binary(RuntimeFeature.OPENAI_WIRE_PROFILE) is None):
        return False
    profile = policy.native_model_profile(model.llm_name)
    return not (profile.supports_reasoning or profile.reasoning_default
                or profile.supports_encrypted_reasoning or profile.supports_reasoning_context)


async def _wire_task_dispatch(request: StructuredInferenceRequest) -> StructuredInferenceRequest:
    # Match the saved Task dispatcher contract, not arbitrary Lab output or a
    # PLAN stage. The optional old hybrid flag must attest only this model.
    if (request.task_id is None or request.conversation_round_id is not None
            or request.output.mode != "tool" or request.output.context
            or request.request_limit != 3 or request.output_retries not in {None, 1}
            or request.parameters != {"temperature": 0.0, "max_tokens": 256} or request.reasoning_effort != "low"
            or request.rust_anthropic_chat_stop or request.rust_groq_serial_output
            or request.profile_fallback_reasoning_effort is not None
            or request.rust_transport_llm_ids != ((request.llm_id,) if request.rust_dispatch else ())):
        return request

    from core import settings
    from core.native_runtime import RuntimeFeature, runtime_binary
    from . import llm_service
    from .resource_discovery import responses_policy_for_model
    from .rust_chat import rust_protocol_transport_available
    from .rust_structured_provider import generic_output_available

    model = await llm_service.get_llm(request.llm_id)
    if (model is None or model.provider.catalog_code != "gemini" or not model.provider.is_active
            or model.llm_name != "gemini-2.5-flash" or responses_policy_for_model(model) is not None
            or not rust_protocol_transport_available(model, protocol="chat")
            or not generic_output_available(request)):
        return request
    try:
        url = URL(model.provider.base_url)
    except InvalidURL:
        return request
    if (url.raw_path.rstrip(b"/") != b"/v1beta/openai" or url.userinfo or url.query or url.fragment
            or not ((url.scheme == "https" and url.host == "generativelanguage.googleapis.com" and url.port is None)
                    or (url.scheme == "http" and url.host in {"127.0.0.1", "::1"}))):
        return request

    if request.rust_dispatch and settings.is_dev:
        if runtime_binary(RuntimeFeature.DISPATCH) is None or runtime_binary(RuntimeFeature.STRUCTURED_WIRE) is None:
            return request
        return request.model_copy(update={"rust_structured_wire": True})
    # The V5 validator already enforces the route, effort and organization
    # enums checked by dispatch. Do not enable its development admission in
    # production, or rewrite the saved request merely to pick the current wire.
    return request.model_copy(update={"rust_dispatch": False, "rust_generic_output": True})


async def _wire_provider_options(request: InferenceRequest) -> InferenceRequest:
    """Reapply current admission to an older request without changing its saved wire options."""
    if isinstance(request, TextInferenceRequest):
        if ("openai_truncation" not in request.parameters
                or request.rust_text_wire or request.rust_text_truncation):
            return request
        from . import llm_service
        from .rust_text import responses_text_truncation

        model = await llm_service.get_llm(request.llm_id)
        if model is not None and responses_text_truncation(request, model) is not None:
            return request.model_copy(update={"rust_text_truncation": True})
        return request

    if (not isinstance(request, StructuredInferenceRequest)
            or not request.profile_fallback_resolved
            or request.rust_dispatch or request.rust_planner or request.rust_structured_wire
            or request.rust_generic_output or request.rust_responses_truncation
            or request.rust_anthropic_chat_stop or request.rust_groq_serial_output
            or request.rust_transport_llm_ids
            or {"openai_truncation", "stop_sequences", "parallel_tool_calls"}.isdisjoint(request.parameters)):
        return request

    from . import llm_service
    from .rust_structured_provider import (
        chat_stop_sequences, groq_serial_output, openai_serial_output, responses_truncation,
    )

    model = await llm_service.get_llm(request.llm_id)
    if model is None:
        return request
    if responses_truncation(request, model) is not None:
        return request.model_copy(update={
            "rust_responses_truncation": True, "rust_transport_llm_ids": (model.id,),
        })
    if chat_stop_sequences(request, model) is not None:
        return request.model_copy(update={"rust_anthropic_chat_stop": True})
    if openai_serial_output(request, model):
        return request.model_copy(update={
            "rust_generic_output": True, "rust_transport_llm_ids": (model.id,),
        })
    # This route may already have a saved backup. Look up only that binding,
    # never choose from the agent's current fallback settings.
    if model.provider.catalog_code == "groq" and request.parameters.get("parallel_tool_calls") is False:
        backup_id = request.profile_fallback_llm_id
        backup = await llm_service.get_llm(backup_id) if backup_id is not None else None
        if groq_serial_output(request, model, secondary=backup):
            return request.model_copy(update={"rust_groq_serial_output": True})
    return request


def _bootstrap_openrouter_synthesis(request: StructuredInferenceRequest, model: LLM) -> bool:
    # Only the historical plain-text synthesis on the installed planner model.
    # In particular the OpenRouter schema/tool stages are not this cohort.
    if (request.purpose != LLMCallPurpose.AGENT_SYNTHESIS
            or request.model_field != PLANNER or request.task_id is None or request.agent_id is None
            or request.agent_run_id is not None or request.correlation_ref is not None
            or request.output.contract != "galaris.planner.synthesis/v1"
            or request.output.mode != "text" or request.output.context
            or request.parameters != {"temperature": 0.2} or request.request_limit != 2
            or request.output_retries is not None or request.profile_fallback_reasoning_effort is not None
            or request.reasoning_effort not in {None, "none", "high"}):
        return False
    provider = model.provider
    if (model.llm_name != "deepseek/deepseek-v4.1-flash-1017" or model.resource_type != "model"
            or "chat" not in model.service_capabilities or not model.input_text or not model.output_text
            or model.is_subscription or provider.catalog_code != "openrouter" or not provider.is_active
            or provider.provider_type != "openai_compatible" or provider.user_id is not None
            or provider.oauth_credentials is not None or provider.configuration):
        return False
    try:
        url = URL(provider.base_url)
    except InvalidURL:
        return False
    if (url.raw_path.rstrip(b"/") != b"/api/v1" or url.userinfo or url.query or url.fragment
            or not ((url.scheme == "https" and url.host == "openrouter.ai" and url.port is None)
                    or (url.scheme == "http" and url.host in {"127.0.0.1", "::1"}))):
        return False

    from core.native_runtime import RuntimeFeature, runtime_binary
    from .resource_discovery import responses_policy_for_model

    policy = responses_policy_for_model(model)
    if (policy is None or policy.store is not False or policy.send_reasoning_ids is not False
            or policy.reasoning_context is not None or policy.reasoning_summary is not None
            or policy.chat_fallback_statuses or policy.native_model_profile is None
            or runtime_binary(RuntimeFeature.PROVIDER_WIRE_PROFILE) is None):
        return False
    profile = policy.native_model_profile(model.llm_name)
    return (profile.system_role == "system" and not profile.supports_encrypted_reasoning
            and not profile.supports_reasoning_context and not profile.supports_reasoning_mode)


async def _wire_hybrid_planner(request: InferenceRequest) -> InferenceRequest:
    # Keep the stage and its planner-specific validators. Only replace the
    # obsolete SDK wire side of an exact, already-admitted planner exchange.
    if (not isinstance(request, StructuredInferenceRequest) or not request.rust_planner
            or request.rust_dispatch or request.rust_structured_wire or request.rust_generic_output
            or request.rust_responses_truncation or request.rust_anthropic_chat_stop or request.rust_groq_serial_output
            or request.rust_transport_llm_ids != (request.llm_id,)
            or request.conversation_round_id is not None or request.process_run_id is not None
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None):
        return request
    from . import llm_service
    from .rust_chat import rust_protocol_transport_available
    from .rust_structured import planner_available
    from .rust_structured_provider import generic_output_available

    if not generic_output_available(request) or not planner_available(request):
        return request
    model = await llm_service.get_llm(request.llm_id)
    if model is None or not rust_protocol_transport_available(model, protocol="responses"):
        return request
    if ((model.provider.catalog_code == "openai-api" and model.provider.is_active and _plain_openai_route(request, model))
            or _bootstrap_openrouter_synthesis(request, model)):
        return request.model_copy(update={"rust_generic_output": True})
    return request


async def worker_execution_request(snapshot: InferenceRead, attempt_id: UUID) -> InferenceRequest:
    """Select a qualified native route only before the first physical submission."""
    if not _initial_unsent_attempt(snapshot, attempt_id):
        return snapshot.request
    request = await _wire_hybrid_planner(await _wire_provider_options(execution_request(snapshot, attempt_id)))
    if (not isinstance(request, StructuredInferenceRequest)
            or request.purpose != LLMCallPurpose.AGENT_DISPATCH
            or request.model_field != DISPATCHER or request.process_run_id is not None
            or request.agent_id is None
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or request.rust_generic_output or request.rust_structured_wire
            or request.rust_planner or request.rust_responses_truncation
            or request.rust_anthropic_chat_stop or request.rust_groq_serial_output):
        return request
    if request.output.contract == _TASK_DISPATCH_OUTPUT:
        return await _wire_task_dispatch(request)
    if (request.task_id is not None or request.conversation_round_id is None or request.agent_run_id is None
            or request.rust_dispatch
            or request.output.contract != "galaris.dispatcher.conversation/v2" or request.output.mode != "prompted"
            or request.output_retries != 0 or request.request_limit is None):
        return request

    from . import llm_service
    from .rust_chat import supports_rust_protocol_transport
    from .rust_structured_provider import generic_output_available

    if not generic_output_available(request):
        return request
    model = await llm_service.get_llm(request.llm_id)
    if (model is None or model.provider.catalog_code not in {"gemini", "openrouter", "openai-api"}
            or not supports_rust_protocol_transport(model)):
        return request
    if model.provider.catalog_code == "openai-api" and not _plain_openai_route(request, model):
        return request
    if model.provider.catalog_code == "openrouter":
        from .resource_discovery import responses_policy_for_model

        # Preserve the old stateless Responses route. Do not select another
        # protocol or server-held history for a historical inference.
        policy = responses_policy_for_model(model)
        if (policy is None or policy.store is not False or policy.send_reasoning_ids is not False
                or policy.chat_fallback_statuses):
            return request
    return request.model_copy(update={"rust_generic_output": True})
