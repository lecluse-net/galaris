"""Transport for the bounded Rust Responses turn."""

from collections.abc import Awaitable, Callable
from typing import Any, Literal
from uuid import UUID, uuid4

from pydantic import JsonValue, TypeAdapter

from app.agent.contracts import AIResult
from core.database import get_db_session, release_db_transaction
from core.native_runtime import NativeProcess, RuntimeFeature, native_process, runtime_binary, runtime_supports
from core.util import as_dict
from .contracts import (
    ProtocolInferenceRequest,
    RustConversationAnswerReplay, RustConversationTaskCreation, RustTaskCreationOutcome,
)
from .embedded_runtime import EmbeddedRoundInference
from .protocol_inference import read_completed_protocol_stream
from .provider_models import LLM
from .rust_chat import rust_protocol_transport_available, rust_turn_protocol
from .rust_responses import infer_native_stream, relay_responses
from .rust_wire import receive_reply_projection


_RESPONSE_ITEMS = TypeAdapter(list[dict[str, JsonValue]])


def conversation_read_protocol(llm: LLM, *, comparing: bool) -> Literal["chat", "responses"] | None:
    feature = RuntimeFeature.CONVERSATION_COMPARE if comparing else RuntimeFeature.CONVERSATION_READ
    binary = runtime_binary(feature)
    return rust_turn_protocol(llm, binary) if binary is not None else None


def conversation_creation_available(llm: LLM) -> bool:
    return (llm.provider.catalog_code == "openrouter" and rust_protocol_transport_available(llm)
            and runtime_binary(RuntimeFeature.CONVERSATION_CREATE) is not None)


async def run_conversation_tool(
    origin: EmbeddedRoundInference, *, prompt: str, instructions: str,
    history: list[dict[str, JsonValue]], replay: list[dict[str, JsonValue]] | None,
    task_uris: list[str] | None = None,
    creation: RustConversationTaskCreation | None = None,
    answer_replay: RustConversationAnswerReplay | None = None,
    on_read: Callable[[str, str, list[dict[str, JsonValue]] | None, AIResult | None], Awaitable[str]] | None = None,
    before_final: Callable[[UUID], Awaitable[None]] | None = None,
    on_text: Callable[[str], Awaitable[None]] | None = None,
    protocol: Literal["chat", "responses"] = "responses",
    openai_responses: bool = False,
) -> AIResult | RustTaskCreationOutcome:
    """Run the external state machine and submit its provider requests to the durable gateway."""
    targets: dict[str, Any]
    if creation is not None:
        binary = runtime_binary(RuntimeFeature.CONVERSATION_CREATE)
        targets = {"task_run": creation.arguments}
    else:
        assert task_uris and on_read is not None
        feature = RuntimeFeature.CONVERSATION_COMPARE if len(task_uris) == 2 else RuntimeFeature.CONVERSATION_READ
        if protocol == "chat":
            feature = RuntimeFeature.NATIVE_TURN
        binary = runtime_binary(feature)
        targets = {"task_uris": task_uris}
        if binary is not None and not runtime_supports(binary, RuntimeFeature.CONVERSATION_COMPARE):
            targets = {"task_uri": task_uris[0]}
    if binary is None:
        raise RuntimeError("The admitted Rust conversation engine is unavailable.")
    project_reply = creation is None and runtime_supports(binary, RuntimeFeature.CONVERSATION_REPLY_PROJECTION)

    async def infer(process: NativeProcess, *, final: bool) -> AIResult:
        frame = await process.receive("infer")
        saved = answer_replay if final else None
        bound = origin if saved is None else origin.model_copy(update={"attempt_id": saved.round_attempt_id})
        request = ProtocolInferenceRequest(
            llm_id=bound.model_id, agent_id=bound.agent_id, agent_run_id=bound.run_id,
            conversation_round_id=bound.round_id, embedded_origin=bound, protocol=protocol,
            prompt=prompt, system_prompt=instructions, purpose=bound.purpose,
            reasoning_effort=bound.reasoning_effort, correlation_ref=bound.correlation_ref,
            rust_chat_stream=protocol == "chat", preserve_message_history=protocol == "chat",
            rust_transport=True, body={**as_dict(frame["body"]), "model": bound.model_code},
        )
        await release_db_transaction()
        if saved is not None:
            result, stream = await read_completed_protocol_stream(saved.inference_id, request)
            await relay_responses(process, stream, on_text=on_text)
            return result
        inference_id = uuid4()
        if final:
            assert before_final is not None
            await before_final(inference_id)
        return await infer_native_stream(process, request, inference_id=inference_id, on_text=on_text if final else None)

    async with native_process(binary, "conversation-read") as process:
        await process.send({"input": history, "instructions": instructions, "replay": replay, "protocol": protocol,
                            "project_reply": project_reply, "openai_responses": openai_responses, **targets})
        if creation is not None:
            async def open_creation() -> AIResult:
                async with get_db_session():
                    return await infer(process, final=False)

            first = await creation.prepare(open_creation) if replay is None else None
            call = await process.receive("create_task")
            call_id = call.get("call_id")
            if not isinstance(call_id, str) or not call_id:
                raise RuntimeError("The Rust conversation requested an invalid Task creation.")
            outcome = await creation.invoke(call_id, _RESPONSE_ITEMS.validate_python(call["items"]), first)
            await process.send({"kind": outcome.status, "resource_uri": outcome.receipt["resource_uri"] if outcome.receipt else None})
            await process.receive(outcome.status)
            if await process.wait():
                raise RuntimeError("The Rust conversation rejected the Task creation result.")
            return outcome
        assert task_uris is not None and on_read is not None
        first = await infer(process, final=False) if replay is None else None
        remaining, call_ids = set(task_uris), set[str]()
        for index in range(len(task_uris)):
            call = await process.receive("read")
            task_uri, call_id = call.get("task_uri"), call.get("call_id")
            if (not isinstance(task_uri, str) or task_uri not in remaining
                    or not isinstance(call_id, str) or not call_id or call_id in call_ids):
                raise RuntimeError("The Rust conversation requested an invalid read.")
            remaining.remove(task_uri)
            call_ids.add(call_id)
            items = _RESPONSE_ITEMS.validate_python(call["items"]) if index == 0 else None
            receipt = await on_read(task_uri, call_id, items, first)
            await process.send({"content": receipt})
        result = await infer(process, final=True)
        if project_reply:
            tail, reply = await receive_reply_projection(process)
            if tail and on_text is not None:
                await on_text(tail)
        else:
            reply = result.result
        terminal = await process.receive("complete")
        exit_code = await process.wait()
        if exit_code or not isinstance(terminal["text"], str) or terminal["text"] != result.result:
            raise RuntimeError("The Rust answer differs from the durable provider result.")
        if reply is None:
            raise RuntimeError("The native conversation returned no reply projection.")
        return result.model_copy(update={"result": reply})
