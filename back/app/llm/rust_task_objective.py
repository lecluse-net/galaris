"""Use the Rust Task objective loop through the durable Responses gateway."""

from collections.abc import Callable
from pathlib import Path

from pydantic import JsonValue, TypeAdapter
from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .contracts import (
    ProtocolInferenceRequest,
    TaskObjectiveCandidate, TaskObjectiveEvidence,
)
from .embedded_runtime import EmbeddedRoundInference
from .provider_models import LLM
from .provider_facade import ReasoningEffort
from .purposes import LLMCallPurpose
from .rust_chat import rust_protocol_transport_available
from .rust_responses import infer_native_stream


_REQUEST_LIMIT = 3
_JSON_OBJECT = TypeAdapter(dict[str, JsonValue])


def _task_objective_binary(llm: LLM) -> Path | None:
    if llm.provider.catalog_code != "openrouter" or not rust_protocol_transport_available(llm):
        return None
    return runtime_binary(RuntimeFeature.TASK_OBJECTIVE)


def task_objective_available(llm: LLM) -> bool:
    return _task_objective_binary(llm) is not None


async def run_task_objective(
    origin: EmbeddedRoundInference, llm: LLM, *, prompt: str, instructions: str,
    reasoning_effort: ReasoningEffort | None, schema: dict[str, JsonValue], evidence: TaskObjectiveEvidence,
    project: Callable[[object], TaskObjectiveCandidate | None],
) -> tuple[dict[str, JsonValue], float]:
    binary = _task_objective_binary(llm)
    if binary is None:
        raise RuntimeError("The admitted Rust Task objective engine is unavailable.")
    attempts, cost = 0, 0.0
    async with native_process(binary, "task-objective") as process:
        await process.send({
            "prompt": prompt, "instructions": instructions, "schema": schema,
            "source_request": evidence.source_request, "target_context": evidence.target_context,
            "allowed_references": sorted(evidence.allowed_references), "target_references": sorted(evidence.target_references),
        })
        while True:
            frame = await process.receive("infer", "validate", "complete", "exhausted")
            match frame["kind"]:
                case "infer":
                    if attempts >= _REQUEST_LIMIT:
                        raise RuntimeError("The Rust Task objective exceeded its provider request budget.")
                    attempts += 1
                    await origin.authorize()
                    result = await infer_native_stream(process, ProtocolInferenceRequest(
                        llm_id=llm.id, agent_id=origin.agent_id, agent_run_id=origin.run_id,
                        conversation_round_id=origin.round_id, correlation_ref=origin.correlation_ref,
                        protocol="responses", purpose=LLMCallPurpose.CONVERSATION_TASK_OBJECTIVE,
                        prompt=prompt, system_prompt=instructions, reasoning_effort=reasoning_effort, rust_transport=True,
                        body={**_JSON_OBJECT.validate_python(frame["body"]), "model": llm.code},
                    ))
                    cost += result.cost
                case "validate":
                    candidate = project(frame["output"])
                    await process.send({"kind": "invalid"} if candidate is None else {"kind": "candidate", **candidate})
                case "complete":
                    if await process.wait():
                        raise RuntimeError("The Rust Task objective process did not complete successfully.")
                    return _JSON_OBJECT.validate_python(frame["output"]), cost
                case "exhausted":
                    raise ValueError("The model failed to produce a valid Task objective within three requests.")
                case _:
                    raise RuntimeError("Unexpected Rust Task objective frame.")
