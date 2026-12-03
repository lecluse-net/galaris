"""Use the current wire renderer for compatible, unsent historical work."""

from uuid import UUID

from httpx import InvalidURL, URL

from .contracts import InferenceRead, InferenceRequest, StructuredInferenceRequest, TextInferenceRequest
from .model_usages import DISPATCHER
from .provider_models import LLM
from .purposes import LLMCallPurpose

_PROCESS_OUTPUTS = frozenset({
    "galaris.process.binary-answer/v1",
    "galaris.process.task-answer/v1",
})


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


def _plain_openai_reply(request: StructuredInferenceRequest, model: LLM) -> bool:
    # This first request has no provider history, server-held state, tools or
    # output retries. OpenAI's policy can describe reasoning replay for other
    # models, but none of it applies to this qualified text model.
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


async def worker_execution_request(snapshot: InferenceRead, attempt_id: UUID) -> InferenceRequest:
    """Select a qualified native route for an unsent historical reply decision."""
    request = execution_request(snapshot, attempt_id)
    if (not isinstance(request, StructuredInferenceRequest)
            or request.purpose != LLMCallPurpose.AGENT_DISPATCH
            or request.model_field != DISPATCHER or request.task_id is not None or request.process_run_id is not None
            or request.conversation_round_id is None or request.agent_run_id is None or request.agent_id is None
            or request.output.contract != "galaris.dispatcher.conversation/v2" or request.output.mode != "prompted"
            or request.output_retries != 0 or request.request_limit is None
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or request.rust_generic_output or request.rust_structured_wire or request.rust_dispatch
            or request.rust_planner or request.rust_responses_truncation
            or not _initial_unsent_attempt(snapshot, attempt_id)):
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
    if model.provider.catalog_code == "openai-api" and not _plain_openai_reply(request, model):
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
