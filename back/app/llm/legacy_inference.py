"""Compatibility adapter for inference paths that still use Pydantic AI."""

import json
import time
from collections.abc import AsyncIterable, Awaitable, Callable
from pathlib import Path
from typing import Any, Literal, TypeVar, cast
from uuid import UUID

from pydantic import BaseModel
from pydantic_ai import messages as pydantic_messages
from pydantic_ai import (
    Agent as PydanticAgent,
    AgentStreamEvent,
    ModelRetry,
    PromptedOutput,
    RunContext,
    Tool as SDKTool,
    UsageLimits,
)
from pydantic_ai.messages import (
    ModelMessage, ModelMessagesTypeAdapter, ModelRequest, ModelResponse, RetryFeedbackPart, RetryInfo, SystemPromptPart,
    ToolCallPart, ToolReturnPart, UserPromptPart,
)
from pydantic_ai.models import Model, ModelRequestParameters
from pydantic_ai.output import OutputObjectDefinition
from pydantic_ai.settings import ModelSettings
from pydantic_ai.tools import ToolDefinition

from core.database import release_db_transaction
from core.native_runtime import NativeProcess, native_process
from .accounting_scope import llm_call_accounting
from .call_capture import TextCallCapture, inference_owner
from .contracts import (
    StructuredInferenceRequest, StructuredInferenceResult, StructuredOutputMode,
    TextInferenceRequest, ToolInferenceResult,
)
from .output_registry import OutputContract, StructuredOutputRetry
from .provider_facade import ReasoningEffort
from .provider_models import LLM
from .purposes import LLMCallPurpose
from .pydantic_ai_utils import build_model_for_llm, estimate_cost_from_usage
from .recording_tool import RecordingTool, RecordingToolInput
from .text_inference import RecordedTextModel


OutputT = TypeVar("OutputT")
_OUTPUT_TOOL = "final_result"


def dump_transcript(messages: list[Any]) -> list[Any]:
    return ModelMessagesTypeAdapter.dump_python(messages, mode="json")


def _record_model(
    model: Model, capture: TextCallCapture, request: StructuredInferenceRequest | TextInferenceRequest,
) -> RecordedTextModel:
    # Preserve admitted owner identities and frozen routing when reconstructing SDK arguments.
    capture.request = {**request.model_dump(mode="json"), **{
        key: value for key, value in capture.request.items() if key not in request.model_fields_set}}
    return RecordedTextModel(model, capture)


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
    max_tokens: int | None,
    output_retries: int | None,
    output_validator: Callable[[OutputT], OutputT] | None,
    count_tokens_before_request: bool,
    agent_run_id: UUID | None,
    conversation_round_id: UUID | None,
    purpose: LLMCallPurpose | str | None,
    model_field: str | None,
    profile_reasoning_effort: ReasoningEffort | None,
    output_mode: StructuredOutputMode,
    capture: TextCallCapture | None,
    request: StructuredInferenceRequest | None,
) -> StructuredInferenceResult[OutputT]:
    model: Model = await build_model_for_llm(
        llm,
        task_id=task_id,
        agent_run_id=agent_run_id,
        conversation_round_id=conversation_round_id,
        agent_id=agent_id,
        purpose=purpose,
        reasoning_effort=profile_reasoning_effort,
        model_field=model_field,
    )
    if capture is not None and request is not None:
        model = _record_model(model, capture, request)
    model_settings: dict[str, Any] = {"temperature": temperature}
    if max_tokens is not None:
        model_settings["max_tokens"] = max_tokens
    kwargs: dict[str, Any] = {
        "output_type": PromptedOutput(output_type) if output_mode == "prompted" else output_type,
        "system_prompt": system_prompt,
        "model_settings": model_settings,
    }
    if output_retries is not None:
        kwargs["retries"] = {"output": output_retries}
    agent: Any = PydanticAgent(model, **kwargs)
    if output_validator is not None:
        validate = output_validator

        def sdk_validate(output: OutputT) -> OutputT:
            try:
                return validate(output)
            except StructuredOutputRetry as exc:
                raise ModelRetry(str(exc)) from exc

        agent.output_validator(sdk_validate)
    if inference_owner.get() is not None:
        await release_db_transaction()
    with llm_call_accounting() as accounting:
        result = await agent.run(
            prompt,
            usage_limits=UsageLimits(
                request_limit=request_limit,
                count_tokens_before_request=count_tokens_before_request,
            ),
        )
    return StructuredInferenceResult(
        output=result.output,
        cost=accounting.cost if accounting.costs else estimate_cost_from_usage(result, llm),
        messages=list(result.all_messages()),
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
    count_tokens_before_request: bool,
    purpose: LLMCallPurpose | str | None,
    model_field: str | None,
    agent_run_id: UUID | None,
    conversation_round_id: UUID | None,
    profile_reasoning_effort: ReasoningEffort | None,
    capture: TextCallCapture | None,
) -> StructuredInferenceResult[str]:
    model: Model = await build_model_for_llm(
        llm,
        task_id=task_id,
        agent_id=agent_id,
        agent_run_id=agent_run_id,
        conversation_round_id=conversation_round_id,
        purpose=purpose,
        reasoning_effort=profile_reasoning_effort,
        model_field=model_field,
    )
    if capture is not None:
        request = TextInferenceRequest(
            llm_id=llm.id, task_id=task_id, agent_id=agent_id,
            agent_run_id=agent_run_id, conversation_round_id=conversation_round_id,
            prompt=prompt, system_prompt=system_prompt,
            parameters={"temperature": temperature, **capture.parameters},
            request_limit=request_limit, count_tokens_before_request=count_tokens_before_request,
            purpose=str(purpose or ""), model_field=model_field,
            reasoning_effort=profile_reasoning_effort,
        )
        model = _record_model(model, capture, request)
    kwargs: dict[str, Any] = {
        "output_type": str,
        "system_prompt": system_prompt,
        "model_settings": {"temperature": temperature},
    }
    agent: Any = PydanticAgent(model, **kwargs)
    if inference_owner.get() is not None:
        # This session belongs to the detached inference root. Return its setup
        # connection before waiting on the provider; ordinary callers keep theirs.
        await release_db_transaction()
    with llm_call_accounting() as accounting:
        result = await agent.run(
            prompt,
            usage_limits=UsageLimits(
                request_limit=request_limit,
                count_tokens_before_request=count_tokens_before_request,
            ),
        )
    return StructuredInferenceResult(
        output=str(result.output),
        cost=accounting.cost if accounting.costs else estimate_cost_from_usage(result, llm),
        messages=list(result.all_messages()),
    )


async def run_recording_tools(
    *,
    llm: LLM,
    prompt: str,
    system_prompt: str,
    tools: list[RecordingToolInput],
    temperature: float,
    request_limit: int,
    tool_calls_limit: int,
    purpose: LLMCallPurpose | str | None,
    effort: ReasoningEffort | None,
    measure_latency: bool,
) -> ToolInferenceResult:
    model = await build_model_for_llm(
        llm,
        task_id=None,
        agent_id=None,
        purpose=purpose,
        reasoning_effort=effort,
    )
    agent: Any = PydanticAgent(
        model,
        output_type=str,
        instructions=system_prompt,
        tools=[SDKTool.from_schema(tool.function, name=tool.name, description=tool.description,
                                   json_schema=tool.parameters, sequential=True)
               if isinstance(tool, RecordingTool) else tool for tool in tools],
        model_settings={"temperature": temperature, "parallel_tool_calls": False},
        retries={"tools": 1, "output": 1},
    )
    first_output_seconds: float | None = None
    first_text_seconds: float | None = None
    started = time.monotonic()

    async def observe(_ctx: RunContext[None], events: AsyncIterable[AgentStreamEvent]) -> None:
        nonlocal first_output_seconds, first_text_seconds
        async for event in events:
            if first_output_seconds is not None and first_text_seconds is not None:
                continue
            content = ""
            text = False
            if isinstance(event, pydantic_messages.PartStartEvent):
                if isinstance(event.part, pydantic_messages.TextPart):
                    content = event.part.content
                    text = True
                elif isinstance(event.part, pydantic_messages.ToolCallPart):
                    content = event.part.tool_name
            elif isinstance(event, pydantic_messages.PartDeltaEvent):
                if isinstance(event.delta, pydantic_messages.TextPartDelta):
                    content = event.delta.content_delta
                    text = True
                elif isinstance(event.delta, pydantic_messages.ToolCallPartDelta):
                    content = event.delta.tool_name_delta or ""
            if content.strip():
                elapsed = time.monotonic() - started
                if first_output_seconds is None:
                    first_output_seconds = elapsed
                if text and first_text_seconds is None:
                    first_text_seconds = elapsed

    with llm_call_accounting() as accounting:
        result = await agent.run(
            prompt,
            event_stream_handler=observe if measure_latency else None,
            usage_limits=UsageLimits(
                request_limit=request_limit,
                tool_calls_limit=tool_calls_limit,
                count_tokens_before_request=True,
            ),
        )
    messages = list(result.all_messages())
    calls: list[dict[str, Any]] = []
    for message in messages:
        if not isinstance(message, pydantic_messages.ModelResponse):
            continue
        for part in message.parts:
            if not isinstance(part, pydantic_messages.ToolCallPart):
                continue
            raw_args = part.args
            if isinstance(raw_args, str):
                try:
                    arguments: Any = json.loads(raw_args)
                except ValueError:
                    arguments = {"raw": raw_args}
            else:
                arguments = raw_args
            calls.append({"name": part.tool_name, "arguments": arguments})
    return ToolInferenceResult(
        output=str(result.output),
        cost=accounting.cost if accounting.costs else estimate_cost_from_usage(result, llm),
        messages=messages,
        tool_calls=calls,
        first_output_seconds=first_output_seconds,
        first_text_seconds=first_text_seconds,
    )


def _parameters(request: StructuredInferenceRequest, contract: OutputContract) -> ModelRequestParameters:
    if request.output.mode == "text":
        return ModelRequestParameters(output_mode="text")
    schema = dict(request.output.json_schema)
    if request.output.mode == "prompted":
        return ModelRequestParameters(output_mode="prompted", output_object=OutputObjectDefinition(
            name=_OUTPUT_TOOL, json_schema=schema, description=contract.output_type.__doc__,
        ))
    return ModelRequestParameters(output_mode="tool", allow_text_output=False, output_tools=[ToolDefinition(
        name=_OUTPUT_TOOL, kind="output", parameters_json_schema=schema, description=contract.output_type.__doc__,
    )])


def _check_call_id(response: ModelResponse, call_id: object) -> str:
    if not isinstance(call_id, str) or not any(
        isinstance(part, ToolCallPart) and part.tool_name == _OUTPUT_TOOL and part.tool_call_id == call_id
        for part in response.parts
    ):
        raise RuntimeError("The Rust model output frame has no matching tool call.")
    return call_id


def _retry(
    response: ModelResponse, call_id: object, feedback: str, *, attempt: int, max_retries: int,
) -> ModelRequest:
    retry: RetryInfo[Literal["validation_error"]] = RetryInfo(
        cause="validation_error", attempt=attempt, max_retries=max_retries,
    )
    if call_id is None:
        return ModelRequest(parts=[RetryFeedbackPart(content=feedback, retry=retry)])
    return ModelRequest(parts=[ToolReturnPart(
        tool_name=_OUTPUT_TOOL, tool_call_id=_check_call_id(response, call_id), content=feedback,
        outcome="retried", retry=retry,
    )])


async def run_hybrid_output_loop(
    binary: Path, request: StructuredInferenceRequest, llm: LLM, capture: TextCallCapture, *,
    stage: str | None, start: dict[str, Any], output_retries: int, contract: OutputContract,
    validate: Callable[[NativeProcess, object], Awaitable[BaseModel | None]],
) -> StructuredInferenceResult[BaseModel]:
    """Support requests admitted with the old Rust loop and SDK message protocol."""
    if request.request_limit is None:
        raise RuntimeError("The admitted SDK output bridge requires a request limit.")
    model = await build_model_for_llm(
        llm, task_id=request.task_id, agent_id=request.agent_id, agent_run_id=request.agent_run_id,
        conversation_round_id=request.conversation_round_id, purpose=request.purpose,
        reasoning_effort=request.reasoning_effort, model_field=request.model_field,
    )
    recorder = RecordedTextModel(model, capture)
    parameters = _parameters(request, contract)
    model_settings = cast(ModelSettings, {"temperature": 0.0, **request.parameters})
    history: list[ModelMessage] = [ModelRequest(parts=[
        SystemPromptPart(content=request.system_prompt), UserPromptPart(content=request.prompt),
    ])]
    request_count = 0
    latest: ModelResponse | None = None
    validated: BaseModel | None = None
    await release_db_transaction()
    async with native_process(binary, "dispatch" if stage is None else "planner") as process, model:
        await process.send(start)
        with llm_call_accounting() as accounting:
            while True:
                frame = await process.receive("infer", "retry", "validate", "complete", "exhausted")
                match frame["kind"]:
                    case "infer":
                        request_count += 1
                        validated = None
                        if request_count > request.request_limit:
                            raise RuntimeError("The Rust output loop exceeded its admitted request limit.")
                        prepared = model.prepare_messages(history, parameters)
                        if request.count_tokens_before_request:
                            await model.count_tokens(prepared, model_settings, parameters)
                        latest = await recorder.request(prepared, model_settings, parameters)
                        history.append(latest)
                        await process.send({
                            "kind": "response", "text": latest.text,
                            "calls": [{"id": part.tool_call_id, "name": part.tool_name, "arguments": part.args}
                                      for part in latest.parts if isinstance(part, ToolCallPart)],
                        })
                    case "retry":
                        if latest is None or not isinstance(frame.get("feedback"), str):
                            raise RuntimeError("The Rust output correction is invalid.")
                        history.append(_retry(
                            latest, frame.get("call_id"), frame["feedback"],
                            attempt=request_count, max_retries=output_retries,
                        ))
                    case "validate":
                        validated = await validate(process, frame["output"])
                    case "complete":
                        if (latest is None or validated is None or frame.get("output") != validated.model_dump(
                            mode="json", by_alias=True, round_trip=True,
                        ) or await process.wait()):
                            raise RuntimeError("The Rust output loop has no matching validated result.")
                        if request.output.mode == "tool":
                            history.append(ModelRequest(parts=[ToolReturnPart(
                                tool_name=_OUTPUT_TOOL, tool_call_id=_check_call_id(latest, frame.get("call_id")),
                                content="Final result processed.", outcome="success",
                            )]))
                        return StructuredInferenceResult(validated, accounting.cost, list(history))
                    case "exhausted":
                        raise ValueError("The model failed to produce a valid output within the admitted limits.")
                    case _:
                        raise RuntimeError("Unexpected Rust model output frame.")
