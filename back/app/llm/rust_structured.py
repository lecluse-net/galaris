"""Connect Rust output loops to the admitted provider and accounting adapters."""

from collections.abc import Callable
from pathlib import Path
from typing import Any, cast

from pydantic import BaseModel, JsonValue, TypeAdapter, ValidationError
from core import settings
from core.database import release_db_transaction
from core.native_runtime import NativeProcess, RuntimeFeature, native_process, runtime_binary
from core.params import runtime_settings
from core.util import as_list
from .accounting_scope import llm_call_accounting
from .call_capture import TextCallCapture, inference_owner
from .contracts import StructuredInferenceRequest, StructuredInferenceResult
from .output_registry import OutputContract, StructuredOutputRetry
from .provider_models import LLM
from .purposes import LLMCallPurpose
from .rust_chat import rust_protocol_transport_available
from .rust_structured_provider import StructuredProvider, bind_scoped_fallback, generic_output_available


_DISPATCH_CONTRACTS = frozenset({"galaris.dispatcher.active/v5", "galaris.dispatcher.conversation/v2"})
_PLANNER_CONTRACTS = {
    LLMCallPurpose.AGENT_PLANNING: ("galaris.planner.plan/v1", "tool", "plan"),
    LLMCallPurpose.AGENT_PLANNING_RECOVERY: ("galaris.planner.recovery/v1", "tool", "recovery"),
    LLMCallPurpose.AGENT_SYNTHESIS: ("galaris.planner.synthesis/v1", "text", "synthesis"),
}
PLANNER_PURPOSES = frozenset(_PLANNER_CONTRACTS)


def dispatch_available(request: StructuredInferenceRequest) -> bool:
    return _dispatch_admitted(request) and runtime_binary(RuntimeFeature.DISPATCH) is not None


def _dispatch_admitted(request: StructuredInferenceRequest) -> bool:
    return (settings.is_dev and request.llm_id in request.rust_transport_llm_ids
            and request.output.contract in _DISPATCH_CONTRACTS and request.request_limit is not None)


def planning_available(llm: LLM) -> bool:
    if runtime_binary(RuntimeFeature.STRUCTURED_OUTPUT) is not None:
        return True
    return settings.is_dev and rust_protocol_transport_available(llm) and runtime_binary(RuntimeFeature.PLANNER) is not None


def _planner_stage(request: StructuredInferenceRequest) -> str | None:
    if request.task_id is None or request.request_limit is None:
        return None
    # Current runtimes render and validate planning exchanges even for providers
    # whose HTTP transport is owned by the host. Retain the old binary handshake
    # only for the historical development route.
    if not generic_output_available(request) and not (
        settings.is_dev and request.llm_id in request.rust_transport_llm_ids
    ):
        return None
    for purpose, (contract, mode, stage) in _PLANNER_CONTRACTS.items():
        if (request.purpose, request.output.contract, request.output.mode) == (purpose, contract, mode):
            return stage
    return None


def planner_available(request: StructuredInferenceRequest) -> bool:
    return _planner_stage(request) is not None and runtime_binary(RuntimeFeature.PLANNER) is not None


def _validate_contract(output: object, contract: OutputContract, *, planner: bool) -> BaseModel:
    candidate = contract.output_type.model_validate(output, context={"rust_planner": True} if planner else None)
    normalized = contract.validator(candidate) if contract.validator is not None else candidate
    if not isinstance(normalized, contract.output_type):
        raise TypeError("The output validator returned an unregistered result type.")
    return normalized


def _dump_model(model: BaseModel) -> JsonValue:
    return cast(JsonValue, model.model_dump(mode="json", by_alias=True, round_trip=True))


async def _validate_output[T](
    process: NativeProcess, output: object, validate: Callable[[object], T], dump: Callable[[T], JsonValue],
) -> tuple[T, JsonValue] | None:
    try:
        normalized = validate(output)
    except StructuredOutputRetry as exc:
        await process.send({"kind": "invalid", "feedback": str(exc)[:2000]})
        return None
    except ValidationError as exc:
        errors = exc.errors(include_url=False, include_context=False, include_input=False)
        feedback = "\n".join(f"{'.'.join(map(str, error['loc']))}: {error['msg']}" for error in errors[:16])
        await process.send({"kind": "invalid", "feedback": feedback[:2000]})
        return None
    serialized = dump(normalized)
    await process.send({"kind": "accepted", "output": serialized})
    return normalized, serialized


async def _run_native_output[T](
    binary: Path, request: StructuredInferenceRequest, llm: LLM, capture: TextCallCapture | None,
    stage: str | None, start: dict[str, Any], limit: int, *,
    validate: Callable[[object], T], dump: Callable[[T], JsonValue],
    description: str | None, output_key: str | None = None,
) -> StructuredInferenceResult[T]:
    gateway = StructuredProvider(binary, request, llm, capture)
    validated: tuple[T, JsonValue] | None = None
    request_count = 0
    if capture is not None and inference_owner.get() is not None:
        await release_db_transaction()
    command = "planner" if stage is not None else "dispatch" if request.rust_dispatch else "structured-output"
    async with native_process(binary, command) as process:
        await process.send({**start, "wire": {
            "schema": request.output.json_schema, "description": description, "output_key": output_key,
            "prompt": request.prompt, "system_prompt": request.system_prompt,
            "parameters": {"temperature": 0.0, **request.parameters},
        }})
        with llm_call_accounting() as accounting:
            while True:
                frame = await process.receive("infer", "validate", "complete", "exhausted")
                match frame["kind"]:
                    case "infer":
                        request_count += 1
                        validated = None
                        if request_count > limit:
                            raise RuntimeError("The Rust output loop exceeded its admitted request limit.")
                        await gateway.infer(process)
                    case "validate":
                        validated = await _validate_output(process, frame["output"], validate, dump)
                    case "complete":
                        transcript = frame.get("transcript")
                        if (validated is None or "output" not in frame or frame["output"] != validated[1]
                                or not isinstance(transcript, list) or await process.wait()):
                            raise RuntimeError("The Rust output loop has no matching validated result.")
                        return StructuredInferenceResult(validated[0], accounting.cost, as_list(transcript))
                    case "exhausted":
                        raise ValueError("The model failed to produce a valid output within the admitted limits.")
                    case _:
                        raise RuntimeError("Unexpected Rust model output frame.")


async def run_output_loop(
    request: StructuredInferenceRequest, llm: LLM, capture: TextCallCapture, contract: OutputContract,
) -> StructuredInferenceResult[BaseModel]:
    stage = _planner_stage(request) if request.rust_planner else None
    if ((request.rust_planner and stage is None)
            or (request.rust_dispatch and not _dispatch_admitted(request))
            or not (request.rust_planner or request.rust_dispatch or request.rust_generic_output)):
        raise RuntimeError("The Rust output loop was not admitted for this request.")
    feature = RuntimeFeature.PLANNER if stage is not None else RuntimeFeature.DISPATCH
    if request.rust_generic_output:
        feature = RuntimeFeature.STRUCTURED_OUTPUT
    elif request.rust_structured_wire:
        feature = RuntimeFeature.STRUCTURED_WIRE
    binary = runtime_binary(feature)
    if binary is None:
        raise RuntimeError("The admitted Rust output loop is unavailable.")
    output_retries = request.output_retries if request.output_retries is not None else 1
    planner_options = {} if stage is None else {
        "stage": stage, "max_depth": runtime_settings.TASK_PLAN_MAX_DEPTH,
        "max_leaves": runtime_settings.TASK_PLAN_MAX_LEAVES,
    }
    start = {
        "schema": request.output.json_schema, "mode": request.output.mode,
        "request_limit": request.request_limit or (output_retries + 1), "output_retries": output_retries, **planner_options,
    }
    if request.rust_structured_wire or request.rust_generic_output:
        limit = min(request.request_limit or (output_retries + 1), output_retries + 1)
        return await _run_native_output(
            binary, request, llm, capture, stage, start, limit,
            validate=lambda value: _validate_contract(value, contract, planner=stage is not None),
            dump=_dump_model, description=contract.output_type.__doc__,
        )
    from .legacy_inference import run_hybrid_output_loop

    async def accept(process: NativeProcess, output: object) -> BaseModel | None:
        validated = await _validate_output(
            process, output, lambda value: _validate_contract(value, contract, planner=stage is not None),
            _dump_model,
        )
        return validated[0] if validated is not None else None

    return await run_hybrid_output_loop(
        binary, request, llm, capture, stage=stage, start=start, output_retries=output_retries,
        contract=contract, validate=accept,
    )


async def run_scoped_output[T](
    binary: Path, request: StructuredInferenceRequest, llm: LLM, adapter: TypeAdapter[T], *,
    validator: Callable[[T], T] | None, description: str | None,
) -> StructuredInferenceResult[T]:
    """Keep local validators in the caller, but admit and journal each native provider turn."""
    request.rust_generic_output = True
    secondary = await bind_scoped_fallback(request, llm)
    if request.task_id is not None:
        from .subscription_policy import (
            CHATGPT_CATALOG_CODE, MailSubscriptionAccessError, SubscriptionAccessError,
            allows_automatic_subscription_fallback, enforce_subscription_access,
        )

        if llm.provider.catalog_code == CHATGPT_CATALOG_CODE and (
            secondary is None or not allows_automatic_subscription_fallback(secondary)
        ):
            try:
                await enforce_subscription_access(llm.provider, task_id=request.task_id)
            except MailSubscriptionAccessError:
                raise
            except SubscriptionAccessError:
                pass  # Each physical exchange still performs normal admission and access checks.
    schema = request.output.json_schema
    output_key = None
    if request.output.mode == "tool" and schema.get("type") != "object":
        output_key = "response"
        nested = dict(schema)
        definitions = nested.pop("$defs", None)
        wrapped: dict[str, JsonValue] = {
            "type": "object", "properties": {output_key: nested},
            "required": [output_key], "additionalProperties": False,
        }
        if definitions is not None:
            wrapped["$defs"] = definitions
        request.output.json_schema = wrapped

    def validate(output: object) -> T:
        value = adapter.validate_python(output)
        return validator(value) if validator is not None else value

    def dump(output: T) -> JsonValue:
        return cast(JsonValue, adapter.dump_python(output, mode="json", by_alias=True, round_trip=True))

    retries = request.output_retries if request.output_retries is not None else 1
    limit = min(request.request_limit or retries + 1, retries + 1)
    return await _run_native_output(
        binary, request, llm, None, None,
        {"mode": request.output.mode, "request_limit": limit, "output_retries": retries},
        limit, validate=validate, dump=dump, description=description, output_key=output_key,
    )
