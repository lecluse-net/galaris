"""Use the Rust wire contract for tool-free text without constructing an SDK agent."""

from __future__ import annotations

from pathlib import Path
from typing import Literal, cast

from pydantic import JsonValue

from core.database import release_db_transaction
from core.native_runtime import RuntimeFeature, native_process, runtime_binary, runtime_supports
from core.util import as_dict
from . import llm_service
from .accounting_scope import llm_call_accounting
from .call_capture import TextCallCapture, inference_owner
from .contracts import ProtocolInferenceRequest, StructuredInferenceResult, TextInferenceRequest
from .openai_profile import openai_wire_profile
from .portable_responses import portable_responses_policy
from .profile_route import (
    ProfileFallbackRoute, fallback_route_scope, profile_fallback_reason, provider_failure_allows_fallback,
)
from .protocol_inference import run_native_wire_call
from .provider_catalog import resolve_provider_profile
from .provider_errors import ProviderHTTPError
from .provider_facade import ReasoningEffort, request_parameter_policy_for
from .provider_models import LLM, LLMProvider
from .resource_discovery import provider_connection, responses_policy_for_model
from .rust_chat import rust_protocol_transport_available
from .subscription_policy import allows_automatic_subscription_fallback
from .wire_profile import WireModelProfile


_PARAMETERS = frozenset({
    "temperature", "max_tokens", "top_p", "presence_penalty", "frequency_penalty", "seed", "stop_sequences",
})


def text_wire_available(parameters: dict[str, JsonValue]) -> bool:
    return not (set(parameters) - _PARAMETERS) and runtime_binary(RuntimeFeature.TEXT_WIRE) is not None


def responses_text_truncation(request: TextInferenceRequest, model: LLM) -> Literal["auto", "disabled"] | None:
    """Keep the Responses option on qualified direct API-key text routes."""
    setting = request.parameters.get("openai_truncation")
    catalog = model.provider.catalog_code
    if (setting not in ("auto", "disabled") or request.llm_id != model.id
            or catalog not in {"openai-api", "huggingface"}
            or set(request.parameters) - {"openai_truncation", "temperature", "max_tokens", "top_p"}
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or any((request.task_id, request.agent_run_id, request.conversation_round_id, request.process_run_id))
            or runtime_binary(RuntimeFeature.TEXT_WIRE) is None
            or not rust_protocol_transport_available(model, protocol="responses")):
        return None
    policy = responses_policy_for_model(model)
    if (policy is None or policy.chat_fallback_statuses
            or "truncation" not in request_parameter_policy_for(
                provider_connection(model.provider, None), model.llm_name,
            ).responses):
        return None
    if catalog == "openai-api" and policy.store is not False:
        return None
    if catalog == "huggingface" and (policy.store is not None or portable_responses_policy(model) is None):
        return None
    return "auto" if setting == "auto" else "disabled"


def wire_model_profile(llm: LLM) -> WireModelProfile:
    responses = responses_policy_for_model(llm)
    if responses is not None:
        return responses.native_model_profile(llm.llm_name) if responses.native_model_profile else WireModelProfile()
    provider: LLMProvider | None = getattr(llm, "provider", None)
    if provider is not None:
        catalog = resolve_provider_profile(catalog_code=provider.catalog_code, base_url=provider.base_url)
        if catalog is not None and not catalog.supports_responses:
            # A cataloged Chat-only provider owns its model names. Its request
            # controls are applied at the gateway, not inferred from OpenAI slugs.
            return WireModelProfile()
    return openai_wire_profile(llm.llm_name)


async def _wire_call(
    binary: Path, request: TextInferenceRequest, llm: LLM, capture: TextCallCapture, *,
    protocol: Literal["chat", "responses"], effort: ReasoningEffort | None, route: ProfileFallbackRoute | None,
) -> tuple[str, list[dict[str, JsonValue]]]:
    responses = responses_policy_for_model(llm)
    profile = wire_model_profile(llm)
    # The envelope is rendered by Rust. Only the provider's declared restrictions are
    # projected here, including explicit null settings and Responses store policy.
    parameters: dict[str, JsonValue] = {"temperature": 0.0, **request.parameters}
    for name in profile.unsupported_parameters:
        parameters.pop(name, None)
    async with native_process(binary, "text-wire") as process:
        await process.send({
            "protocol": protocol, "model": llm.code, "prompt": request.prompt,
            "system_prompt": request.system_prompt,
            "system_role": profile.system_role,
            "parameters": parameters,
            "store": responses.store if responses is not None else None,
            "reasoning_summary": (
                responses.reasoning_summary
                if responses is not None and profile.supports_reasoning else None
            ),
        })
        body = cast(dict[str, JsonValue], as_dict((await process.receive("request"))["body"]))
        if await process.wait() != 0:
            raise RuntimeError("The Rust text request builder did not exit cleanly.")
    if request.rust_text_truncation:
        truncation = responses_text_truncation(request, llm)
        if protocol != "responses" or responses is None or truncation is None:
            raise RuntimeError("The admitted Responses text option is unavailable.")
        body["truncation"] = truncation
        if profile.supports_encrypted_reasoning:
            body["include"] = ["reasoning.encrypted_content"]
        if profile.supports_reasoning_context and responses.reasoning_context == "all_turns":
            body["reasoning"] = {**as_dict(body.get("reasoning")), "context": "all_turns"}
    wire = ProtocolInferenceRequest(
        llm_id=llm.id, prompt=request.prompt, system_prompt=request.system_prompt,
        task_id=request.task_id, agent_id=request.agent_id, agent_run_id=request.agent_run_id,
        conversation_round_id=request.conversation_round_id, process_run_id=request.process_run_id,
        purpose=request.purpose, correlation_ref=request.correlation_ref, reasoning_effort=effort,
        protocol=protocol, body=body, profile_fallback=route, preserve_message_history=True,
        rust_transport=(runtime_supports(binary, RuntimeFeature.LIVE_CHAT_PROVIDER_TRANSPORT)
                        and rust_protocol_transport_available(llm, protocol=protocol)),
    )
    with fallback_route_scope(route):
        reply = await run_native_wire_call(
            binary, wire, llm, capture, plain_text=True,
            chat_thinking_tags=profile.thinking_tags if protocol == "chat" else None,
        )
    output = str(reply["text"])
    return output, [
        {"kind": "request", "protocol": protocol, "body": body},
        {"kind": "response", "text": output},
    ]


async def run_text_wire(
    request: TextInferenceRequest, llm: LLM, capture: TextCallCapture, effort: ReasoningEffort | None,
) -> StructuredInferenceResult[str]:
    binary = runtime_binary(RuntimeFeature.TEXT_WIRE)
    if binary is None:
        raise RuntimeError("The admitted Rust text runtime is unavailable.")
    secondary = None
    secondary_effort = None
    route = request.profile_fallback
    if request.profile_fallback_resolved:
        if request.profile_fallback_llm_id is not None:
            secondary = await llm_service.get_llm(request.profile_fallback_llm_id)
            secondary_effort = request.profile_fallback_reasoning_effort
    elif request.allow_profile_fallback:
        fallback = await llm_service.get_agent_fallback_model(
            request.agent_id, llm.id, model_field=request.model_field, purpose=request.purpose,
        )
        if fallback is not None:
            profile_id, secondary, secondary_effort = fallback
            route = ProfileFallbackRoute(profile_id=profile_id)

    async def invoke(
        model: LLM, effort: ReasoningEffort | None, route: ProfileFallbackRoute | None,
    ) -> tuple[str, list[dict[str, JsonValue]]]:
        policy = responses_policy_for_model(model)
        if inference_owner.get() is not None:
            await release_db_transaction()
        if policy is not None:
            try:
                return await _wire_call(binary, request, model, capture, protocol="responses", effort=effort, route=route)
            except ProviderHTTPError as exc:
                if capture.observer_failed or exc.status_code not in policy.chat_fallback_statuses:
                    raise
        return await _wire_call(binary, request, model, capture, protocol="chat", effort=effort, route=route)

    with llm_call_accounting() as accounting:
        try:
            output, messages = await invoke(llm, effort, route)
        except Exception as exc:
            if capture.observer_failed or secondary is None or route is None or not provider_failure_allows_fallback(
                exc, allow_subscription_fallback=allows_automatic_subscription_fallback(secondary),
            ):
                raise
            output, messages = await invoke(secondary, secondary_effort, route.model_copy(update={
                "from_llm_id": llm.id, "reason": profile_fallback_reason(exc),
            }))
    return StructuredInferenceResult(output, accounting.cost, messages)
