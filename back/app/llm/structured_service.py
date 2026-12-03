"""Route structured, text and effect-free tool inference to their admitted runtime."""

from __future__ import annotations

from collections.abc import Callable, Generator
from contextlib import contextmanager
from contextvars import ContextVar
from typing import Any, TypeVar, cast
from uuid import UUID

from pydantic import BaseModel, JsonValue, TypeAdapter

from . import llm_service
from .contracts import (
    StructuredInferenceResult as StructuredInferenceResult,
    StructuredOutputMode,
    ToolInferenceResult as ToolInferenceResult,
)
from .output_registry import StructuredOutputRetry as StructuredOutputRetry
from .provider_facade import ReasoningEffort
from .provider_models import LLM
from .purposes import LLMCallPurpose
from .recording_tool import RecordingToolInput


_reasoning_scope: ContextVar[tuple[ReasoningEffort | None] | None] = ContextVar(
    "llm_reasoning_scope", default=None
)


@contextmanager
def reasoning_effort_scope(effort: ReasoningEffort | None) -> Generator[None]:
    """Freeze resolved reasoning across a composed inference, including an explicit None."""
    token = _reasoning_scope.set((effort,))
    try:
        yield
    finally:
        _reasoning_scope.reset(token)


async def resolve_reasoning_effort(
    model_field: str | None, agent_id: int | None, override: ReasoningEffort | None = None
) -> ReasoningEffort | None:
    scope = _reasoning_scope.get()
    if scope is not None:
        return scope[0]
    if override is not None:
        return override
    return (
        await llm_service.get_profile_reasoning_effort_for_agent_id(model_field, agent_id)
        if model_field is not None
        else None
    )


OutputT = TypeVar("OutputT")


async def run_structured(
    *,
    llm: LLM,
    output_type: type[OutputT],
    prompt: str,
    system_prompt: str,
    task_id: UUID | None,
    agent_id: int | None,
    temperature: float,
    request_limit: int | None,
    max_tokens: int | None = None,
    output_retries: int | None = None,
    output_validator: Callable[[OutputT], OutputT] | None = None,
    count_tokens_before_request: bool = True,
    agent_run_id: UUID | None = None,
    conversation_round_id: UUID | None = None,
    purpose: LLMCallPurpose | str | None = None,
    model_field: str | None = None,
    reasoning_effort_override: ReasoningEffort | None = None,
    output_mode: StructuredOutputMode = "tool",
    output_context: dict[str, JsonValue] | None = None,
    task_planning_operation: str | None = None,
) -> StructuredInferenceResult[OutputT]:
    from .call_capture import text_call_capture
    from .contracts import StructuredInferenceRequest, StructuredOutputSpec
    from .output_registry import for_registered_type, for_type

    profile_reasoning_effort = await resolve_reasoning_effort(
        model_field, agent_id, reasoning_effort_override
    )
    capture = text_call_capture.get()
    if task_planning_operation is not None and (capture is None or not capture.structured or not capture.durable):
        raise ValueError("Planning recovery requires a durable structured inference.")
    if output_context is not None and (capture is None or not capture.structured or not capture.durable):
        raise ValueError("Validation context requires a durable structured inference.")
    request: StructuredInferenceRequest | None = None
    if capture is None:
        from .rust_structured_provider import generic_output_available, scoped_output_binary

        # A plain str has always meant native text to the compatibility agent,
        # not a scalar tool result. Keep that wire contract for the Rust loop.
        native_mode: StructuredOutputMode = "text" if output_type is str and output_mode == "tool" else output_mode
        specification = for_registered_type(output_type, output_validator, mode=native_mode)
        binary = scoped_output_binary()
        if specification is not None or binary is not None:
            adapter = TypeAdapter[OutputT](output_type)

            registered_parameters: dict[str, JsonValue] = {"temperature": temperature}
            if max_tokens is not None:
                registered_parameters["max_tokens"] = max_tokens
            registered = StructuredInferenceRequest(
                llm_id=llm.id, task_id=task_id, agent_id=agent_id,
                agent_run_id=agent_run_id, conversation_round_id=conversation_round_id,
                prompt=prompt, system_prompt=system_prompt, parameters=registered_parameters,
                request_limit=request_limit, count_tokens_before_request=count_tokens_before_request,
                purpose=str(purpose or ""), model_field=model_field, reasoning_effort=profile_reasoning_effort,
                output=specification or StructuredOutputSpec(
                    # This local descriptor is never admitted as a durable validation contract.
                    contract="galaris.scoped-output/v1", mode=native_mode,
                    json_schema=cast(dict[str, JsonValue], adapter.json_schema()),
                ),
                output_retries=output_retries,
            )
            if specification is not None and generic_output_available(registered):
                from .inference_execution import run_structured as run_durable_structured

                return await run_durable_structured(registered, output_type)
            if binary is not None:
                from .rust_structured import run_scoped_output

                description = registered.output.json_schema.get("description")
                return await run_scoped_output(
                    binary, registered, llm, adapter, validator=output_validator,
                    description=description if isinstance(description, str) else None,
                )
    if capture is not None and capture.structured:
        parameters: dict[str, Any] = {"temperature": temperature}
        if max_tokens is not None:
            parameters["max_tokens"] = max_tokens
        request = StructuredInferenceRequest(
            llm_id=llm.id, task_id=task_id, agent_id=agent_id,
            agent_run_id=agent_run_id, conversation_round_id=conversation_round_id,
            prompt=prompt, system_prompt=system_prompt,
            parameters={**parameters, **capture.parameters},
            request_limit=request_limit, count_tokens_before_request=count_tokens_before_request,
            purpose=str(purpose or ""), model_field=model_field,
            reasoning_effort=profile_reasoning_effort,
            output=(for_type(output_type, output_validator, mode=output_mode, context=output_context)
                    if capture.durable else StructuredInferenceRequest.model_validate(capture.request).output),
            output_retries=output_retries,
            rust_transport_llm_ids=capture.rust_transport_llm_ids,
        )
        if capture.durable:
            from .inference_execution import run_structured as run_durable_structured

            return await run_durable_structured(request, output_type, task_planning_operation=task_planning_operation)

    from .legacy_inference import run_structured as run_legacy_structured

    return await run_legacy_structured(
        llm=llm, output_type=output_type, prompt=prompt, system_prompt=system_prompt,
        task_id=task_id, agent_id=agent_id, temperature=temperature, request_limit=request_limit,
        max_tokens=max_tokens, output_retries=output_retries, output_validator=output_validator,
        count_tokens_before_request=count_tokens_before_request, agent_run_id=agent_run_id,
        conversation_round_id=conversation_round_id, purpose=purpose, model_field=model_field,
        profile_reasoning_effort=profile_reasoning_effort, output_mode=output_mode, capture=capture,
        request=request,
    )


async def run_prompted(
    *,
    llm: LLM,
    output_type: type[OutputT],
    prompt: str,
    system_prompt: str,
    task_id: UUID | None,
    agent_id: int | None,
    temperature: float,
    request_limit: int | None,
    max_tokens: int | None = None,
    output_retries: int = 0,
    count_tokens_before_request: bool = True,
    agent_run_id: UUID | None = None,
    conversation_round_id: UUID | None = None,
    purpose: LLMCallPurpose | str | None = None,
    model_field: str | None = None,
    reasoning_effort_override: ReasoningEffort | None = None,
) -> StructuredInferenceResult[OutputT]:
    """Describe the JSON schema in the prompt and validate the text without exposing tools."""

    return await run_structured(
        llm=llm,
        output_type=output_type,
        prompt=prompt,
        system_prompt=system_prompt,
        task_id=task_id,
        agent_id=agent_id,
        temperature=temperature,
        request_limit=request_limit,
        max_tokens=max_tokens,
        output_retries=output_retries,
        count_tokens_before_request=count_tokens_before_request,
        agent_run_id=agent_run_id,
        conversation_round_id=conversation_round_id,
        purpose=purpose,
        model_field=model_field,
        reasoning_effort_override=reasoning_effort_override,
        output_mode="prompted",
    )


async def run_text(
    *,
    llm: LLM,
    prompt: str,
    system_prompt: str,
    task_id: UUID | None,
    agent_id: int | None,
    temperature: float,
    request_limit: int | None,
    count_tokens_before_request: bool = True,
    purpose: LLMCallPurpose | str | None = None,
    model_field: str | None = None,
    agent_run_id: UUID | None = None,
    conversation_round_id: UUID | None = None,
) -> StructuredInferenceResult[str]:
    """Generate plain text without tools or an output schema."""
    from .call_capture import text_call_capture
    from .contracts import TextInferenceRequest

    profile_reasoning_effort = await resolve_reasoning_effort(model_field, agent_id)
    capture = text_call_capture.get()
    if capture is None or capture.durable:
        parameters: dict[str, JsonValue] = {"temperature": temperature, **(capture.parameters if capture else {})}
        from .rust_text import text_wire_available

        if capture is not None or text_wire_available(parameters):
            from .inference_execution import run_text as run_durable_text

            return await run_durable_text(TextInferenceRequest(
                llm_id=llm.id, task_id=task_id, agent_id=agent_id,
                agent_run_id=agent_run_id, conversation_round_id=conversation_round_id,
                prompt=prompt, system_prompt=system_prompt, parameters=parameters,
                request_limit=request_limit, count_tokens_before_request=count_tokens_before_request,
                purpose=str(purpose or ""), model_field=model_field,
                reasoning_effort=profile_reasoning_effort,
            ))

    from .legacy_inference import run_text as run_legacy_text

    return await run_legacy_text(
        llm=llm, prompt=prompt, system_prompt=system_prompt, task_id=task_id, agent_id=agent_id,
        temperature=temperature, request_limit=request_limit,
        count_tokens_before_request=count_tokens_before_request, purpose=purpose,
        model_field=model_field, agent_run_id=agent_run_id, conversation_round_id=conversation_round_id,
        profile_reasoning_effort=profile_reasoning_effort, capture=capture,
    )


async def run_text_with_tools(
    *,
    llm: LLM,
    prompt: str,
    system_prompt: str,
    tools: list[RecordingToolInput],
    temperature: float = 0.0,
    request_limit: int = 4,
    tool_calls_limit: int = 3,
    purpose: LLMCallPurpose | str | None = None,
    model_field: str | None = None,
    measure_latency: bool = False,
    max_tokens: int | None = None,
    output_type: type[BaseModel] | None = None,
) -> ToolInferenceResult:
    """Run effect-free tools and return their transcript.

    With an output type, the native loop requires a typed final answer, returns
    its canonical JSON, and counts all corrective calls against the same physical
    budget. That form cannot fall back to another model or protocol.
    """
    from .rust_recording_tools import recording_tools_binary, run_recording_tools, structured_recording_binary

    effort = await resolve_reasoning_effort(model_field, None)
    binary = structured_recording_binary() if output_type is not None else recording_tools_binary()
    if binary is not None:
        return await run_recording_tools(
            binary, llm=llm, prompt=prompt, system_prompt=system_prompt, tools=tools, temperature=temperature,
            request_limit=request_limit, tool_calls_limit=tool_calls_limit, purpose=str(purpose or ""),
            model_field=model_field, reasoning_effort=effort, measure_latency=measure_latency,
            max_tokens=max_tokens, output_type=output_type,
        )
    if output_type is not None or max_tokens is not None:
        raise RuntimeError("The required native recording loop is unavailable.")

    from .legacy_inference import run_recording_tools as run_legacy_recordings

    return await run_legacy_recordings(
        llm=llm, prompt=prompt, system_prompt=system_prompt, tools=tools, temperature=temperature,
        request_limit=request_limit, tool_calls_limit=tool_calls_limit, purpose=purpose,
        effort=effort, measure_latency=measure_latency,
    )


__all__ = [
    "StructuredInferenceResult",
    "ToolInferenceResult",
    "StructuredOutputRetry",
    "run_prompted",
    "run_structured",
    "run_text",
    "run_text_with_tools",
]
