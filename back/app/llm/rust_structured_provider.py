"""Provider admission and persistence for the Rust structured inference loop."""

from collections.abc import Callable
from pathlib import Path
from typing import Any, Literal

from app.agent.contracts import AIMessage
from core.database import release_db_transaction
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary
from core.util import as_dict
from . import llm_service
from .call_capture import TextCallCapture, inference_owner
from .contracts import ProtocolInferenceRequest, StructuredInferenceRequest
from .portable_responses import portable_responses_policy
from .profile_route import (
    ProfileFallbackRoute, fallback_route_scope, profile_fallback_reason, provider_failure_allows_fallback,
)
from .protocol_inference import run_native_wire_call, run_structured_turn
from .provider_errors import ProviderHTTPError
from .provider_facade import ReasoningEffort, request_parameter_policy_for
from .provider_models import LLM
from .resource_discovery import provider_connection, responses_policy_for_model
from .rust_chat import rust_protocol_transport_available
from .rust_text import wire_model_profile
from .subscription_policy import allows_automatic_subscription_fallback
from .wire_profile import WireModelProfile


_PARAMETERS = frozenset({"temperature", "max_tokens", "top_p", "presence_penalty", "frequency_penalty", "seed"})


def scoped_output_binary() -> Path | None:
    return runtime_binary(RuntimeFeature.SCOPED_STRUCTURED_OUTPUT)


async def bind_scoped_fallback(request: StructuredInferenceRequest, llm: LLM) -> LLM | None:
    if not request.allow_profile_fallback:
        return None
    fallback = await llm_service.get_agent_fallback_model(
        request.agent_id, llm.id, model_field=request.model_field, purpose=request.purpose,
    )
    if fallback is None:
        return None
    profile, secondary, effort = fallback
    request.profile_fallback = ProfileFallbackRoute(profile_id=profile)
    request.profile_fallback_llm_id = secondary.id
    request.profile_fallback_reasoning_effort = effort
    return secondary


def generic_output_available(request: StructuredInferenceRequest) -> bool:
    schema_type = request.output.json_schema.get("type")
    return (
        schema_type == ("string" if request.output.mode == "text" else "object")
        and not (set(request.parameters) - _PARAMETERS)
        and runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is not None
    )


def responses_truncation(request: StructuredInferenceRequest, model: LLM) -> Literal["auto", "disabled"] | None:
    """Keep the SDK setting on qualified, standalone Responses routes."""
    setting = request.parameters.get("openai_truncation")
    if setting not in ("auto", "disabled") or request.llm_id != model.id:
        return None
    catalog = model.provider.catalog_code
    if (catalog not in {"openai-api", "huggingface"}
            or request.output.mode not in {"tool", "prompted"} or request.output.json_schema.get("type") != "object"
            or set(request.parameters) - (_PARAMETERS | {"openai_truncation"})
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or any((request.task_id, request.agent_run_id, request.conversation_round_id, request.process_run_id))
            or runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is None
            or not rust_protocol_transport_available(model, protocol="responses")
            or "truncation" not in request_parameter_policy_for(
                provider_connection(model.provider, None), model.llm_name,
            ).responses):
        return None
    if catalog == "openai-api":
        # This cohort is stateless and has no reasoning or protocol fallback.
        # In particular don't move another model's provider-specific settings.
        policy = responses_policy_for_model(model)
        if (not model.provider.is_active or model.llm_name not in {"gpt-4o-mini", "gpt-4.1"}
                or request.reasoning_effort not in {None, "none"}
                or set(request.parameters) - {"openai_truncation", "temperature", "max_tokens", "top_p"}
                or policy is None or policy.store is not False or policy.chat_fallback_statuses):
            return None
    elif portable_responses_policy(model) is None:
        return None
    return "auto" if setting == "auto" else "disabled"


def chat_stop_sequences(request: StructuredInferenceRequest, model: LLM) -> list[str] | None:
    """Retain the SDK setting on qualified direct Chat Completions routes."""
    setting = request.parameters.get("stop_sequences")
    catalog = model.provider.catalog_code
    qualified = catalog == "anthropic-api" or (catalog == "mistral" and model.llm_name == "mistral-small-latest")
    if (not isinstance(setting, list) or not 1 <= len(setting) <= 4 or request.llm_id != model.id
            or not qualified
            or request.output.mode not in {"tool", "prompted"} or request.output.json_schema.get("type") != "object"
            or set(request.parameters) - (_PARAMETERS | {"stop_sequences"})
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or any((request.task_id, request.agent_run_id, request.conversation_round_id, request.process_run_id))
            or runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is None
            or responses_policy_for_model(model) is not None
            or not rust_protocol_transport_available(model, protocol="chat")
            or "stop" not in request_parameter_policy_for(
                provider_connection(model.provider, None), model.llm_name,
            ).chat):
        return None
    sequences: list[str] = []
    for sequence in setting:
        if not isinstance(sequence, str) or not sequence.strip():
            return None
        sequences.append(sequence)
    return sequences


def _groq_serial_model(model: LLM) -> bool:
    if (model.provider.catalog_code != "groq"
            or not rust_protocol_transport_available(model, protocol="responses")):
        return False
    policy = portable_responses_policy(model)
    if (policy is None or policy.store is not None or policy.reasoning_context is not None
            or policy.reasoning_summary is not None or "parallel_tool_calls" not in request_parameter_policy_for(
                provider_connection(model.provider, None), model.llm_name,
            ).responses):
        return False
    profile = wire_model_profile(model)
    return not profile.supports_encrypted_reasoning and not profile.supports_reasoning_context


def groq_serial_output(request: StructuredInferenceRequest, model: LLM, *, secondary: LLM | None = None) -> bool:
    """Honor explicit serial output on the primary and any frozen compatible backup."""
    if (request.parameters.get("parallel_tool_calls") is not False or request.llm_id != model.id
            or request.output.mode != "tool" or request.output.json_schema.get("type") != "object"
            or set(request.parameters) - {"parallel_tool_calls", "temperature", "max_tokens", "top_p"}
            or not request.profile_fallback_resolved
            or any((request.task_id, request.agent_run_id, request.conversation_round_id, request.process_run_id))
            or runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is None
            or not _groq_serial_model(model)):
        return False
    route = request.profile_fallback
    if route is None:
        return request.profile_fallback_llm_id is None and secondary is None
    return (request.allow_profile_fallback and route.from_llm_id is None and route.reason is None
            and secondary is not None and secondary.id != model.id and request.profile_fallback_llm_id == secondary.id
            and _groq_serial_model(secondary))


def openai_serial_output(request: StructuredInferenceRequest, model: LLM) -> bool:
    """The qualified direct Responses renderer emits exactly one serial output tool."""
    with_reasoning = model.llm_name == "gpt-5.4"
    if (request.parameters.get("parallel_tool_calls") is not False or request.llm_id != model.id
            or model.provider.catalog_code != "openai-api" or not model.provider.is_active
            or (not with_reasoning
                and model.llm_name not in {"gpt-4o", "gpt-4o-mini", "gpt-4.1", "gpt-4.1-mini", "gpt-4.1-nano"})
            or request.output.mode != "tool" or request.output.json_schema.get("type") != "object"
            or set(request.parameters) - {"parallel_tool_calls", "temperature", "max_tokens", "top_p"}
            or not request.profile_fallback_resolved or request.profile_fallback is not None
            or request.profile_fallback_llm_id is not None
            or any((request.task_id, request.agent_run_id, request.conversation_round_id, request.process_run_id))
            or runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is None
            or not rust_protocol_transport_available(model, protocol="responses")):
        return False
    policy = responses_policy_for_model(model)
    if policy is None or policy.store is not False or policy.chat_fallback_statuses:
        return False
    params = request_parameter_policy_for(provider_connection(model.provider, None), model.llm_name)
    if "parallel_tool_calls" not in params.responses:
        return False
    if not with_reasoning:
        return request.reasoning_effort in {None, "none"}
    # This reasoning profile has a self-contained encrypted replay item, not
    # a provider-side response reference. Do not select an unqualified effort
    # or accept sampling controls that the active reasoning route drops.
    if (model.provider.provider_type != "openai_compatible" or model.is_subscription
            or request.reasoning_effort not in {"low", "medium"} or request.reasoning_effort not in params.efforts
            or set(request.parameters) - {"parallel_tool_calls", "max_tokens"}
            or policy.reasoning_context != "all_turns" or policy.reasoning_summary != "auto"
            or policy.send_reasoning_ids is not True or not params.forced_tools_when_reasoning
            or runtime_binary(RuntimeFeature.OPENAI_WIRE_PROFILE) is None):
        return False
    profile = wire_model_profile(model)
    return (profile.supports_reasoning and profile.supports_encrypted_reasoning
            and profile.supports_reasoning_context and profile.supports_forced_tool_choice)


def structured_wire_available(request: StructuredInferenceRequest, models: tuple[LLM, ...]) -> bool:
    if not (request.rust_dispatch or request.rust_planner) or set(request.parameters) - _PARAMETERS:
        return False
    needed = {request.llm_id, request.profile_fallback_llm_id} - {None}
    if not needed.issubset(request.rust_transport_llm_ids):
        return False
    if runtime_binary(RuntimeFeature.STRUCTURED_WIRE) is None:
        return False
    # Keep provider policies that require a protocol fallback or server-side
    # reasoning state on the SDK path until that policy has a wire contract.
    for model in models:
        if model.id not in needed:
            continue
        policy = responses_policy_for_model(model)
        if policy is not None and (policy.chat_fallback_statuses or policy.reasoning_context
                                   or policy.reasoning_summary or policy.send_reasoning_ids is not False):
            return False
    return True


class StructuredProvider:
    def __init__(
        self, binary: Path, request: StructuredInferenceRequest, llm: LLM, capture: TextCallCapture | None,
        *, on_message: Callable[[AIMessage], None] | None = None, allow_protocol_fallback: bool = True,
    ) -> None:
        self.binary = binary
        self.request = request
        self.capture = capture
        self.llm = llm
        self.effort: ReasoningEffort | None = request.reasoning_effort
        self.route = request.profile_fallback
        self.secondary_id = request.profile_fallback_llm_id
        self.on_message = on_message
        self.allow_protocol_fallback = allow_protocol_fallback

    async def _invoke(
        self, process: NativeProcess, protocol: Literal["chat", "responses"],
    ) -> dict[str, Any]:
        request, llm = self.request, self.llm
        responses = responses_policy_for_model(llm)
        generic = request.rust_generic_output
        policy = request_parameter_policy_for(provider_connection(llm.provider, None), llm.llm_name)
        profile = wire_model_profile(llm) if generic or responses is not None else WireModelProfile()
        tags = profile.thinking_tags
        # DeepSeek with thinking enabled can use the schema but may reject a
        # specifically forced function. The Rust loop still validates the result.
        force = profile.supports_forced_tool_choice and (
            policy.forced_tools_when_reasoning or self.effort == "none"
        )
        route: dict[str, Any] = {
            "kind": "route", "protocol": protocol, "model": llm.code,
            "system_role": profile.system_role,
            "thinking_tags": tags,
            "store": responses.store if responses is not None else None, "force_tool": force,
        }
        if generic:
            route["unsupported_parameters"] = profile.unsupported_parameters
            route["omit_strict_tool_definition"] = not profile.supports_strict_tool_definition
            if protocol == "chat":
                thinking_mode = profile.chat_thinking_mode
                route["chat_reasoning_field"] = (
                    profile.chat_thinking_field if thinking_mode == "field" else thinking_mode
                )
                route["chat_requires_reasoning_field"] = (
                    thinking_mode == "field"
                    and profile.chat_thinking_requires_field
                    and (self.effort != "none" if self.effort is not None else policy.reasoning_default)
                )
            elif responses is not None:
                context = responses.reasoning_context
                reasoning: dict[str, str] = {}
                if profile.supports_reasoning and self.effort != "none":
                    if profile.supports_reasoning_context:
                        reasoning["context"] = context or "all_turns"
                    elif context in {"auto", "current_turn"}:
                        reasoning["context"] = context
                    if responses.reasoning_summary is not None:
                        reasoning["summary"] = responses.reasoning_summary
                encrypted = profile.supports_encrypted_reasoning
                route.update(reasoning_fields=reasoning, encrypted_reasoning=encrypted,
                             replay_response_items=encrypted if responses.send_reasoning_ids is None
                             else responses.send_reasoning_ids)
        await process.send(route)
        frame = await process.receive("request")
        body = as_dict(frame.get("body"))
        if body.get("stream") is not True or body.get("model") != llm.code:
            raise RuntimeError("The structured request does not match the admitted route.")
        if request.rust_responses_truncation:
            truncation = responses_truncation(request, llm)
            if protocol != "responses" or truncation is None:
                raise RuntimeError("The admitted structured Responses option is unavailable.")
            body["truncation"] = truncation
        if request.rust_anthropic_chat_stop:
            stop = chat_stop_sequences(request, llm)
            if protocol != "chat" or stop is None:
                raise RuntimeError("The admitted structured Chat stop sequences are unavailable.")
            body["stop"] = stop
        if request.rust_groq_serial_output and (
            protocol != "responses" or body.get("parallel_tool_calls") is not False or not _groq_serial_model(llm)
        ):
            raise RuntimeError("The admitted Groq Responses serial output option is unavailable.")
        if (generic and "parallel_tool_calls" in request.parameters and not request.rust_groq_serial_output
                and (protocol != "responses" or body.get("parallel_tool_calls") is not False)):
            raise RuntimeError("The Rust Responses renderer did not honor serial output.")
        wire = ProtocolInferenceRequest(
            llm_id=llm.id, prompt=request.prompt, system_prompt=request.system_prompt,
            task_id=request.task_id, agent_id=request.agent_id, agent_run_id=request.agent_run_id,
            conversation_round_id=request.conversation_round_id, process_run_id=request.process_run_id,
            purpose=request.purpose, reasoning_effort=self.effort, correlation_ref=request.correlation_ref,
            protocol=protocol, body=body, rust_transport=(
                not generic or (llm.id in request.rust_transport_llm_ids and protocol == "responses")
            ), preserve_message_history=True, profile_fallback=self.route,
            structured_thinking_tags=tags if generic and protocol == "chat" else None,
        )
        with fallback_route_scope(self.route):
            if self.capture is None:
                return await run_structured_turn(wire, on_message=self.on_message)
            return await run_native_wire_call(
                self.binary, wire, llm, self.capture, gateway_projection=generic,
                chat_thinking_tags=wire.structured_thinking_tags,
            )

    def _observer_failed(self) -> bool:
        return self.capture is not None and self.capture.observer_failed

    async def _exchange(self, process: NativeProcess) -> dict[str, Any]:
        responses = responses_policy_for_model(self.llm)
        if responses is not None:
            try:
                return await self._invoke(process, "responses")
            except ProviderHTTPError as exc:
                if (not self.allow_protocol_fallback or self._observer_failed() or not self.request.rust_generic_output
                        or exc.status_code not in responses.chat_fallback_statuses):
                    raise
            await process.send({"kind": "fallback"})
        return await self._invoke(process, "chat")

    async def infer(self, process: NativeProcess) -> None:
        try:
            reply = await self._exchange(process)
        except Exception as exc:
            if self._observer_failed() or self.secondary_id is None or self.route is None:
                raise
            # Only an explicit HTTP rejection can open this backup. A lost
            # connection, even before a first fragment, may have submitted work.
            if self.request.rust_groq_serial_output and not isinstance(exc, ProviderHTTPError):
                raise
            secondary = await llm_service.get_llm(self.secondary_id)
            if secondary is None:
                raise LookupError("Structured fallback model not found.") from exc
            if not provider_failure_allows_fallback(
                exc, allow_subscription_fallback=allows_automatic_subscription_fallback(secondary),
            ):
                raise
            self.route = self.route.model_copy(update={
                "from_llm_id": self.llm.id, "reason": profile_fallback_reason(exc),
            })
            self.llm = secondary
            self.effort = self.request.profile_fallback_reasoning_effort
            self.secondary_id = None
            if self.capture is not None and inference_owner.get() is not None:
                await release_db_transaction()
            await process.send({"kind": "fallback"})
            reply = await self._exchange(process)
        await process.send({**reply, "kind": "response"})
