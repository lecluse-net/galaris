"""Host port for the Rust loop that runs only local recording callbacks."""

import asyncio
from inspect import isawaitable, iscoroutinefunction
from pathlib import Path
from time import monotonic
from typing import Any, cast

from pydantic import BaseModel, JsonValue, ValidationError
from pydantic_core import to_jsonable_python

from app.agent.contracts import AIMessage
from core.native_runtime import NativeProcess, RuntimeFeature, native_process, runtime_binary
from core.util import as_dict, as_list
from .accounting_scope import llm_call_accounting
from .contracts import StructuredInferenceRequest, StructuredOutputSpec, ToolInferenceResult
from .provider_facade import ReasoningEffort
from .provider_models import LLM
from .recording_tool import BoundRecordingTool, RecordingToolInput, bind_recording_tool
from .rust_structured_provider import StructuredProvider, bind_scoped_fallback


def recording_tools_binary() -> Path | None:
    return runtime_binary(RuntimeFeature.RECORDING_TOOL_LOOP)


def structured_recording_binary() -> Path | None:
    return runtime_binary(RuntimeFeature.RECORDING_STRUCTURED_OUTPUT)


type PreparedCalls = dict[str, tuple[str, dict[str, Any]]]


def _validation_feedback(error: ValidationError) -> str:
    errors = error.errors(include_url=False, include_context=False, include_input=False)
    return "\n".join(f"{'.'.join(map(str, item['loc']))}: {item['msg']}" for item in errors[:16])[:2000]


async def _prepare(
    process: NativeProcess, frame: dict[str, Any], tools: dict[str, BoundRecordingTool], used: set[str],
    prepared: PreparedCalls,
) -> None:
    name: object = frame.get("name")
    call_id: object = frame.get("id")
    arguments: object = frame.get("arguments")
    if (not isinstance(name, str) or name not in tools or not isinstance(call_id, str)
            or not call_id or call_id in used or not isinstance(arguments, dict)):
        raise RuntimeError("The Rust recording callback does not match an admitted tool.")
    used.add(call_id)
    tool = tools[name]
    try:
        bound = tool.bind(as_dict(arguments))
    except ValidationError as exc:
        await process.send({"kind": "invalid", "id": call_id, "feedback": _validation_feedback(exc)})
        return
    prepared[call_id] = (name, bound)
    await process.send({"kind": "prepared", "id": call_id})


async def _dispatch(
    process: NativeProcess, frame: dict[str, Any], tools: dict[str, BoundRecordingTool], prepared: PreparedCalls,
) -> None:
    call_id: object = frame.get("id")
    if not isinstance(call_id, str) or call_id not in prepared:
        raise RuntimeError("The Rust recording callback has no validated proposal.")
    name, bound = prepared.pop(call_id)
    if frame.get("name") != name:
        raise RuntimeError("The Rust recording callback changed the admitted tool.")
    tool = tools[name]
    callback = tool.definition.function
    if iscoroutinefunction(callback):
        output = await callback(**bound)
    else:
        output = await asyncio.to_thread(callback, **bound)
        if isawaitable(output):
            output = await output
    await process.send({"kind": "accepted", "id": call_id, "output": to_jsonable_python(output)})


async def _validate_result(
    process: NativeProcess, frame: dict[str, Any], output_type: type[BaseModel],
    used: set[str],
) -> tuple[JsonValue, str] | None:
    identity: object = frame.get("id")
    if not isinstance(identity, str) or not identity or identity in used:
        raise RuntimeError("The Rust recording result does not match an admitted provider call.")
    used.add(identity)
    try:
        model = output_type.model_validate(frame.get("output"))
    except ValidationError as exc:
        await process.send({"kind": "invalid", "id": identity, "feedback": _validation_feedback(exc)})
        return None
    result = cast(JsonValue, model.model_dump(mode="json", by_alias=True, round_trip=True))
    await process.send({"kind": "accepted", "id": identity, "output": result})
    return result, model.model_dump_json(by_alias=True, round_trip=True)


async def run_recording_tools(
    binary: Path, *, llm: LLM, prompt: str, system_prompt: str, tools: list[RecordingToolInput],
    temperature: float, request_limit: int, tool_calls_limit: int, purpose: str,
    model_field: str | None, reasoning_effort: ReasoningEffort | None, measure_latency: bool,
    max_tokens: int | None = None, output_type: type[BaseModel] | None = None,
) -> ToolInferenceResult:
    bound: dict[str, BoundRecordingTool] = {}
    for tool in tools:
        declared = bind_recording_tool(tool)
        name = declared.definition.name
        if not name or name in bound:
            raise ValueError("Recording tool names must be nonempty and distinct.")
        bound[name] = declared
    if tool_calls_limit < 0:
        raise ValueError("A recording tool limit cannot be negative.")
    output_tool = None
    if output_type is not None:
        schema = output_type.model_json_schema(mode="validation")
        if schema.get("type") != "object" or "final_result" in bound:
            raise ValueError("A recording result requires an object schema and a distinct final_result tool.")
        output_tool = {
            "name": "final_result", "description": "Return the final structured answer.",
            "parameters": schema, "strict": False,
        }
    request = StructuredInferenceRequest(
        llm_id=llm.id, prompt=prompt, system_prompt=system_prompt, purpose=purpose, model_field=model_field,
        reasoning_effort=reasoning_effort, parameters={"temperature": temperature}, request_limit=request_limit,
        rust_generic_output=True,
        output=StructuredOutputSpec(contract="galaris.scoped-recordings/v1", mode="text", json_schema={"type": "string"}),
    )
    if max_tokens is not None:
        if max_tokens < 1:
            raise ValueError("A recording output token limit must be positive.")
        request.parameters["max_tokens"] = max_tokens
    if output_type is None:
        await bind_scoped_fallback(request, llm)
    first_output: float | None = None
    first_text: float | None = None
    started = monotonic()

    def observe(message: AIMessage) -> None:
        nonlocal first_output, first_text
        text = message.type == "text" and bool(message.content.strip())
        tool = message.type == "tool" and bool(message.tool_call_external_id and message.tool_name)
        if text or tool:
            elapsed = monotonic() - started
            if first_output is None:
                first_output = elapsed
            if text and first_text is None:
                first_text = elapsed

    provider = StructuredProvider(
        binary, request, llm, None, on_message=observe if measure_latency else None,
        allow_protocol_fallback=output_type is None,
    )
    used: set[str] = set()
    prepared: PreparedCalls = {}
    request_count = 0
    tool_count = 0
    validated: tuple[JsonValue, str] | None = None
    async with native_process(binary, "recording-tool-loop") as process:
        await process.send({
            "wire": {"prompt": prompt, "system_prompt": system_prompt, "schema": {},
                     "parameters": request.parameters},
            "tools": [{"name": tool.definition.name, "description": tool.definition.description,
                       "parameters": tool.definition.parameters} for tool in bound.values()],
            "request_limit": request_limit, "tool_limit": tool_calls_limit,
            "output_tool": output_tool,
        })
        with llm_call_accounting() as accounting:
            while True:
                frame = await process.receive("infer", "prepare", "tool", "validate", "complete", "failed")
                if frame["kind"] == "infer":
                    request_count += 1
                    if request_count > request_limit or prepared or validated is not None:
                        raise RuntimeError("The recording loop cannot start another provider call.")
                    await provider.infer(process)
                elif frame["kind"] == "prepare":
                    await _prepare(process, frame, bound, used, prepared)
                elif frame["kind"] == "tool":
                    tool_count += 1
                    if tool_count > tool_calls_limit:
                        raise RuntimeError("The recording loop exceeded the admitted tool limit.")
                    await _dispatch(process, frame, bound, prepared)
                elif frame["kind"] == "validate":
                    if output_type is None or prepared or validated is not None:
                        raise RuntimeError("The Rust recording loop received an unexpected validation frame.")
                    validated = await _validate_result(process, frame, output_type, used)
                elif frame["kind"] == "failed":
                    raise RuntimeError(str(frame["error"]))
                else:
                    output: object = frame.get("output")
                    if output_type is not None:
                        if validated is None or output != validated[0]:
                            raise RuntimeError("The Rust recording loop has no matching validated result.")
                        output = validated[1]
                    if not isinstance(output, str) or prepared or await process.wait():
                        raise RuntimeError("The Rust recording loop returned an invalid result.")
                    return ToolInferenceResult(
                        output=output, cost=accounting.cost, messages=as_list(frame["transcript"]),
                        tool_calls=[as_dict(call) for call in as_list(frame["calls"])],
                        first_output_seconds=first_output, first_text_seconds=first_text,
                    )
