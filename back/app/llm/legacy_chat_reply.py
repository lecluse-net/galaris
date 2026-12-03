"""Lookup a legacy conversation's completed text exchange without submitting one."""

from __future__ import annotations

from base64 import b64decode
from collections.abc import AsyncIterator
import json
from datetime import datetime
from math import isfinite
from typing import TYPE_CHECKING, Any
from uuid import UUID

from sqlalchemy import or_, select

from app.agent.contracts import AIResult
from core.database import get_db
from core.native_runtime import RuntimeFeature, native_process, runtime_binary
from core.util import as_dict, as_list

from .contracts import ProtocolInferenceRequest
from .inference_journal import call_usage
from .inference_reader import snapshot, wire
from .models import LLMCall, LLMInferenceAttempt
from .purposes import LLMCallPurpose
from .rust_wire import relay_chunks

if TYPE_CHECKING:
    from .facade import LegacyChatTaskRead


def _encoded_value(value: object, expected: object) -> bool:
    if not isinstance(value, str):
        return False
    try:
        return json.dumps(json.loads(value), sort_keys=True) == json.dumps(expected, sort_keys=True)
    except (ValueError, RecursionError):
        return False


def _task_call_item(item: dict[str, Any], receipt: LegacyChatTaskRead, *, wire_input: bool = False) -> bool:
    return (item.get("type") == "function_call" and item.get("name") == "task_get"
            and item.get("call_id") == receipt["call_id"]
            and (item.get("id") == receipt["item_id"] or (wire_input and item.get("id") is None))
            and (item.get("status") == "completed" or (wire_input and item.get("status") is None))
            and item.keys() <= {"type", "name", "call_id", "id", "status", "arguments"}
            and _encoded_value(item.get("arguments"), {"task_id": receipt["task_uri"]}))


def _responses_terminal(terminal: dict[str, Any], provider_response_id: str, model: str, item_id: str, text: str) -> bool:
    outputs = as_list(terminal.get("output"))
    if (terminal.get("object") != "response" or terminal.get("status") != "completed"
            or terminal.get("id") != provider_response_id or terminal.get("model") != model
            or terminal.get("error") is not None or terminal.get("incomplete_details") is not None or len(outputs) != 1):
        return False
    return _responses_item(as_dict(outputs[0]), item_id, text)


def _responses_item(item: dict[str, Any], item_id: str, text: str) -> bool:
    parts = as_list(item.get("content"))
    if (item.get("type") != "message" or item.get("role") != "assistant" or item.get("status") != "completed"
            or item.get("id") != item_id or len(parts) != 1):
        return False
    part = as_dict(parts[0])
    return part.get("type") == "output_text" and part.get("text") == text and part.get("annotations") in ([], None)


def _chat_terminal(terminal: dict[str, Any], provider_response_id: str, model: str, text: str) -> bool:
    choices = as_list(terminal.get("choices"))
    if (terminal.get("object") != "chat.completion" or terminal.get("id") != provider_response_id
            or terminal.get("model") != model or terminal.get("error") is not None or len(choices) != 1):
        return False
    choice = as_dict(choices[0])
    return (choice.get("index") == 0 and choice.get("finish_reason") == "stop"
            and choice.get("message") == {"role": "assistant", "content": text})


def _chat_task_call(item: dict[str, Any], receipt: LegacyChatTaskRead) -> bool:
    function = as_dict(item.get("function"))
    return (item.keys() == {"id", "type", "function"} and item.get("type") == "function"
            and item.get("id") == receipt["call_id"] and function.keys() == {"name", "arguments"}
            and function.get("name") == "task_get"
            and _encoded_value(function.get("arguments"), {"task_id": receipt["task_uri"]}))


def _chat_task_message(message: dict[str, Any], receipt: LegacyChatTaskRead) -> bool:
    calls = as_list(message.get("tool_calls"))
    return (message.keys() == {"role", "content", "tool_calls"} and message.get("role") == "assistant"
            and message.get("content") is None and len(calls) == 1 and _chat_task_call(as_dict(calls[0]), receipt))


def _chat_task_snapshot(raw: dict[str, Any], model: str, receipt: LegacyChatTaskRead) -> bool:
    choices = as_list(raw.get("choices"))
    if (raw.get("object") != "chat.completion" or raw.get("id") != receipt["provider_response_id"]
            or raw.get("model") != model or raw.get("error") is not None or len(choices) != 1):
        return False
    choice = as_dict(choices[0])
    return (choice.get("index") == 0 and choice.get("finish_reason") == "tool_calls"
            and _chat_task_message(as_dict(choice.get("message")), receipt))


def _chat_request(request: ProtocolInferenceRequest, prompt: str, prior_text: tuple[str, ...]) -> bool:
    body = request.body
    if (body.get("response_format") not in (None, {"type": "text"}) or body.get("n") not in (None, 1)
            or body.get("function_call") not in (None, "auto", "none")):
        return False
    messages = as_list(body.get("messages"))
    expected = [{"role": "assistant" if position % 2 else "user", "content": content}
                for position, content in enumerate((*prior_text, prompt))]
    if len(messages) == len(expected):
        return messages == expected
    if len(messages) != len(expected) + 1 or messages[1:] != expected:
        return False
    instructions = as_dict(messages[0])
    return (instructions.keys() == {"role", "content"} and instructions.get("role") in ("system", "developer")
            and isinstance(instructions.get("content"), str))


def _chat_task_request(
    request: ProtocolInferenceRequest, prompt: str, receipt: LegacyChatTaskRead,
) -> list[object] | None:
    body = request.body
    messages = as_list(body.get("messages"))
    tools = [as_dict(tool) for tool in as_list(body.get("tools"))]
    if (len(messages) < 3 or body.get("parallel_tool_calls") is not False or body.get("tool_choice") not in (None, "auto")
            or sum(as_dict(tool.get("function")).get("name") == "task_get" for tool in tools) != 1
            or any(tool.get("type") != "function" for tool in tools)):
        return None
    assistant, returned = (as_dict(message) for message in messages[-2:])
    if (not _chat_task_message(assistant, receipt) or returned.keys() != {"role", "tool_call_id", "content"}
            or returned.get("role") != "tool" or returned.get("tool_call_id") != receipt["call_id"]
            or not _encoded_value(returned.get("content"), receipt["result"])):
        return None
    prefix = messages[:-2]
    return prefix if _chat_request(request.model_copy(update={"body": {**body, "messages": prefix}}), prompt, ()) else None


def _chat_task_wire_frame(payload: dict[str, Any], receipt: LegacyChatTaskRead, finished: bool) -> bool | None:
    """Bind the call-only frame shape. Rust assembles the tool and requires its terminator."""
    if payload.keys() - {"id", "object", "model", "created", "system_fingerprint", "service_tier", "choices", "usage"}:
        return None
    choices = payload.get("choices")
    if choices == []:
        return True if finished and isinstance(payload.get("usage"), dict) else None
    if not isinstance(choices, list) or len(as_list(choices)) != 1 or finished:
        return None
    choice = as_dict(as_list(choices)[0])
    reason = choice.get("finish_reason")
    delta = as_dict(choice.get("delta"))
    if (choice.keys() - {"index", "delta", "finish_reason", "logprobs"} or choice.get("index") != 0
            or choice.get("logprobs") is not None or reason not in (None, "tool_calls")
            or not isinstance(choice.get("delta"), dict) or delta.keys() - {"role", "content", "tool_calls"}
            or delta.get("role") not in (None, "assistant") or delta.get("content") not in (None, "")):
        return None
    calls = delta.get("tool_calls")
    if calls is not None:
        items = as_list(calls)
        if not isinstance(calls, list) or len(items) > 1:
            return None
        if items:
            tool = as_dict(items[0])
            raw_function = tool.get("function")
            function = as_dict(raw_function)
            if (tool.keys() - {"index", "id", "type", "function"} or tool.get("index") != 0
                    or tool.get("id") not in (None, receipt["call_id"]) or tool.get("type") not in (None, "function")
                    or (raw_function is not None and not isinstance(raw_function, dict))
                    or function.keys() - {"name", "arguments"} or function.get("name") not in (None, "task_get")
                    or (function.get("arguments") is not None and not isinstance(function["arguments"], str))):
                return None
    return reason == "tool_calls"


async def _verify_chat_wire(
    inference_id: UUID, attempt_id: UUID, call_id: UUID, *, provider_response_id: str, model: str, text: str,
    item_id: str | None = None, task_read: LegacyChatTaskRead | None = None,
) -> bool:
    """Use the retained cursor and a strict native decoder, never a gateway fallback."""
    binary = runtime_binary(RuntimeFeature.DURABLE_PROTOCOL_CODEC if item_id is None else RuntimeFeature.SCOPED_STRUCTURED_OUTPUT)
    if binary is None:
        return False
    retained = bytearray()
    cursor, count = 0, 0
    maximum = 1024 * 1024
    chat_read = task_read if item_id is None else None
    try:
        while True:
            status, records, result = await wire(inference_id, attempt_id, cursor)
            if status != "completed":
                return False
            if not records:
                if result is None or result.metadata.get("llm_call_id") != str(call_id):
                    return False
                break
            for sequence, frame in records:
                count += 1
                if sequence <= cursor or count > 4096:
                    return False
                cursor = sequence
                if count == 1:
                    code = frame.get("status")
                    original_headers = as_dict(frame.get("headers"))
                    headers = {key.lower(): value for key, value in original_headers.items()}
                    if (frame.get("phase") != "headers" or frame.get("stream") is not True
                            or type(code) is not int or not 200 <= code < 300
                            or headers.get("x-galaris-llm-call-id") != str(call_id)
                            or (chat_read is not None
                                and sum(key.lower() == "x-galaris-llm-call-id" for key in original_headers) != 1)):
                        return False
                    continue
                data = frame.get("data")
                if (frame.get("phase") != "chunk" or not isinstance(data, str)
                        or len(data) > 4 * ((maximum - len(retained) + 2) // 3)):
                    return False
                retained.extend(b64decode(data, validate=True))
                if len(retained) > maximum:
                    return False

        # The SDK boundary relayed one JSON object per SSE data line. Bind all
        # of those objects to the same physical completion before decoding.
        # The proxy already normalized line endings; reject other framing here
        # so the bind cannot overlook a frame that the codec understands.
        frames = bytes(retained)
        if b"\r" in frames or frames.startswith(b"\xef\xbb\xbf"):
            return False
        created = completed = False
        chat_tool_finished = False
        last_sequence = -1
        for line in frames.split(b"\n"):
            if line.startswith(b"data:") and (data := line[5:].strip()) != b"[DONE]":
                payload = as_dict(json.loads(data))
                if item_id is None:
                    if (payload.get("id") != provider_response_id or payload.get("object") != "chat.completion.chunk"
                            or payload.get("model") != model):
                        return False
                    if chat_read is not None:
                        step = _chat_task_wire_frame(payload, chat_read, chat_tool_finished)
                        if step is None:
                            return False
                        chat_tool_finished = step
                    continue
                kind, sequence = payload.get("type"), payload.get("sequence_number")
                if type(sequence) is not int or sequence <= last_sequence or completed:
                    return False
                last_sequence = sequence
                if kind in ("response.created", "response.in_progress", "response.completed"):
                    origin = as_dict(payload.get("response"))
                    if (origin.get("id") != provider_response_id or origin.get("model") != model
                            or (not created and kind != "response.created")):
                        return False
                    if kind == "response.created":
                        if created:
                            return False
                        created = True
                    if kind == "response.completed":
                        completed = True
                elif not created or payload.get("output_index") != 0:
                    return False
                elif kind in ("response.output_item.added", "response.output_item.done"):
                    item = as_dict(payload.get("item"))
                    if task_read is None:
                        if item.get("id") != item_id or item.get("type") != "message" or item.get("role") != "assistant":
                            return False
                    elif (item.get("id") != item_id or item.get("type") != "function_call" or item.get("name") != "task_get"
                            or item.get("call_id") != task_read["call_id"] or (kind == "response.output_item.done" and
                                not _task_call_item(item, task_read))):
                        return False
                elif task_read is not None:
                    if (kind not in ("response.function_call_arguments.delta", "response.function_call_arguments.done")
                            or payload.get("item_id") != item_id):
                        return False
                elif (kind not in ("response.content_part.added", "response.output_text.delta", "response.output_text.done",
                                   "response.content_part.done") or payload.get("item_id") != item_id
                        or payload.get("content_index") != 0):
                    return False
        if (item_id is not None and not (created and completed)) or (chat_read is not None and not chat_tool_finished):
            return False

        async def chunks() -> AsyncIterator[bytes]:
            yield frames

        async def discard(_frames: list[dict[str, Any]]) -> None:
            pass  # The old bytes were already journaled. Do not write any new events.

        async with native_process(binary, "chat-journal" if item_id is None else "responses-structured-journal") as process:
            await relay_chunks(process, chunks(), kind="message", on_frames=discard)
            terminal = await process.receive("complete", "error")
            if terminal["kind"] != "complete" or await process.wait() != 0:
                return False
            reply = as_dict(terminal.get("reply"))
            if item_id is None:
                if chat_read is not None:
                    calls = as_list(reply.get("calls"))
                    if reply.get("text") != "" or reply.get("reasoning") != "" or len(calls) != 1:
                        return False
                    tool = as_dict(calls[0])
                    return (tool.keys() == {"id", "name", "arguments"} and tool.get("id") == chat_read["call_id"]
                            and tool.get("name") == "task_get"
                            and _encoded_value(tool.get("arguments"), {"task_id": chat_read["task_uri"]}))
                return reply == {"text": text, "reasoning": "", "calls": []}
            items = as_list(reply.get("response_items"))
            if task_read is not None:
                return (reply.get("text") == "" and reply.get("reasoning_items") == [] and len(items) == 1
                        and _task_call_item(as_dict(items[0]), task_read)
                        and isinstance(reply.get("calls"), list) and len(reply["calls"]) == 1)
            return (reply.get("text") == text and reply.get("calls") == [] and reply.get("reasoning_items") == []
                    and len(items) == 1 and _responses_item(as_dict(items[0]), item_id, text))
    except (ValueError, RuntimeError, LookupError, OSError):
        return False


def _observed_chat_read(first: LLMCall, last: LLMCall, task_read: LegacyChatTaskRead) -> bool:
    # Admission of the second SDK request attaches the actual tool output to
    # the original physical call. A pending trace is not a read receipt.
    if len(first.tool_calls) != 1:
        return False
    [tool] = first.tool_calls
    started_at, completed_at = tool.get("started_at"), tool.get("completed_at")
    if not isinstance(started_at, str) or not isinstance(completed_at, str):
        return False
    try:
        bound_start, bound_completion = datetime.fromisoformat(started_at), datetime.fromisoformat(completed_at)
    except ValueError:
        return False
    return (tool.get("id") == task_read["call_id"] and tool.get("type") == "function" and tool.get("name") == "task_get"
            and tool.get("arguments") == {"task_id": task_read["task_uri"]} and tool.get("status") == "completed"
            and bound_start == first.started_at and bound_completion.tzinfo is not None
            and task_read["finished_at"] <= bound_completion <= last.started_at
            and _encoded_value(tool.get("result"), task_read["result"]))


async def _prove_original_chat_read(
    first: LLMCall, last: LLMCall, request: ProtocolInferenceRequest, task_read: LegacyChatTaskRead,
    input_prefix: list[object], started: datetime, *, sequential: bool, model: str,
) -> AIResult | None:
    chat = task_read["item_id"] is None
    if (first.id == last.id or first.inference_attempt_id is None or first.inference_attempt_id == last.inference_attempt_id
            or first.agent_id != last.agent_id or first.agent_run_id != last.agent_run_id
            or first.conversation_round_id != last.conversation_round_id or first.user_id != last.user_id
            or first.requester_user_id != last.requester_user_id or first.llm_id != last.llm_id
            or first.task_id is not None or first.task_attempt_id is not None or first.deep_session_id is not None
            or first.deep_submission_id is not None or first.process_run_id is not None or first.media_generation_id is not None
            or first.purpose != last.purpose or first.status != "completed" or not first.stream or first.is_subscription
            or first.provider_code != last.provider_code or first.fallback_profile_id is not None or first.correlation_ref is not None
            or first.effective_model != last.effective_model or first.upstream_request_id != task_read["provider_response_id"]
            or first.upstream_request_id == last.upstream_request_id or first.finish_reason != "tool_calls"
            or first.response_text or first.reasoning or not isfinite(first.cost) or first.cost < 0
            or first.completed_at is None or not (
                started <= first.started_at <= first.completed_at <= task_read["started_at"]
                <= task_read["finished_at"] <= last.started_at)
            or not _observed_chat_read(first, last, task_read)
            or len(first.raw_response) > 256_000):
        return None
    try:
        raw = as_dict(json.loads(first.raw_response))
    except (ValueError, RecursionError):
        return None
    if chat:
        if not _chat_task_snapshot(raw, model, task_read):
            return None
    else:
        items = as_list(raw.get("output"))
        if (raw.get("id") != task_read["provider_response_id"] or raw.get("object") != "response"
                or raw.get("model") != first.effective_model or raw.get("status") != "completed"
                or len(items) != 1 or not _task_call_item(as_dict(items[0]), task_read)):
            return None
    inference_id = await get_db().scalar(select(LLMInferenceAttempt.inference_id).where(
        LLMInferenceAttempt.id == first.inference_attempt_id,
    ))
    if inference_id is None:
        return None
    journal = await snapshot(inference_id)
    previous = journal.request
    if (journal.status != "completed" or journal.replay_of_id is not None or len(journal.attempts) != 1
            or not isinstance(previous, ProtocolInferenceRequest)
            or previous.model_dump(exclude={"body", "prompt", "system_prompt"}) != request.model_dump(
                exclude={"body", "prompt", "system_prompt"})
            or previous.body != {**request.body, ("messages" if chat else "input"): input_prefix}):
        return None
    [attempt] = journal.attempts
    result = attempt.result
    if (attempt.status != "completed" or attempt.id != first.inference_attempt_id or attempt.call_ids != [first.id]
            or result is None or not result.success or result.cost != first.cost or result.result
            or ((sequential or chat) and result.usage != call_usage(first))
            or result.structured_output is not None or result.metadata.get("llm_call_id") != str(first.id)
            or not await _verify_chat_wire(inference_id, attempt.id, first.id,
                provider_response_id=task_read["provider_response_id"], model=model if chat else first.effective_model, text="",
                item_id=task_read["item_id"], task_read=task_read)):
        return None
    return result


async def read_legacy_chat_reply(
    round_id: UUID, agent_id: int, requester: int, *, started: datetime, finished: datetime,
    prompt: str, model: str, provider_response_id: str, item_id: str | None, text: str, prior_text: tuple[str, ...] = (),
    task_read: LegacyChatTaskRead | None = None,
    task_read_sequence: tuple[LegacyChatTaskRead, LegacyChatTaskRead] | None = None,
) -> AIResult | None:
    """Use the original physical receipt and its committed inference result together."""
    # This cohort has no extra dispatch, media or other billed operation to
    # reconstruct. Discover only by the two indexed source references, not text.
    if task_read is not None and task_read_sequence is not None:
        return None
    reads = task_read_sequence if task_read_sequence is not None else (task_read,) if task_read is not None else ()
    sequential = task_read_sequence is not None
    expected_count = 1 + len(reads)
    calls = (await get_db().scalars(select(LLMCall).where(or_(
        LLMCall.conversation_round_id == round_id, LLMCall.agent_run_id == round_id,
    )).order_by(LLMCall.started_at, LLMCall.id).limit(expected_count + 1).execution_options(include_historized=True))).all()
    if len(calls) != expected_count:
        return None
    call = calls[-1]
    chat = item_id is None
    if ((prior_text and len(prior_text) != 4) or (reads and prior_text)
            or (reads and chat and (sequential or model != "mistral-small-2503"))
            or any((read["item_id"] is None) != chat for read in reads)):
        return None
    if (call.agent_run_id != round_id or call.conversation_round_id != round_id or call.agent_id != agent_id
            or call.purpose != LLMCallPurpose.CONVERSATION_TEXT or call.status != "completed" or not call.stream
            or call.requester_user_id not in (None, requester) or call.user_id != requester
            or call.task_id is not None or call.task_attempt_id is not None or call.deep_session_id is not None
            or call.deep_submission_id is not None or call.process_run_id is not None or call.media_generation_id is not None
            or call.fallback_profile_id is not None or call.correlation_ref is not None or call.inference_attempt_id is None
            or call.llm_id is None or call.is_subscription or call.provider_code != ("mistral" if chat else "openai-api")
            or (call.upstream_request_id != provider_response_id if chat else call.effective_model != model)
            or call.completed_at is None or not started <= call.started_at <= call.completed_at <= finished
            or call.finish_reason != "stop" or call.reasoning or call.tool_calls or call.response_text != text
            or not isfinite(call.cost) or call.cost < 0 or len(call.raw_response) > 256_000):
        return None
    try:
        terminal = as_dict(json.loads(call.raw_response))
    except (ValueError, RecursionError):
        return None
    if not (_chat_terminal(terminal, provider_response_id, model, text) if item_id is None
            else _responses_terminal(terminal, provider_response_id, model, item_id, text)):
        return None

    inference_id = await get_db().scalar(select(LLMInferenceAttempt.inference_id).where(
        LLMInferenceAttempt.id == call.inference_attempt_id,
    ))
    if inference_id is None:
        return None
    journal = await snapshot(inference_id)
    request = journal.request
    if (journal.status != "completed" or journal.replay_of_id is not None or len(journal.attempts) != 1
            or not isinstance(request, ProtocolInferenceRequest) or not request.sdk_request
            or request.protocol != ("chat" if chat else "responses")
            or request.embedded_origin is not None or request.profile_fallback is not None or request.correlation_ref is not None
            or request.conversation_round_id != round_id or request.agent_run_id != round_id or request.agent_id != agent_id
            or request.task_id is not None or request.deep_session_id is not None or request.process_run_id is not None
            or request.purpose != LLMCallPurpose.CONVERSATION_TEXT or request.llm_id != call.llm_id
            or request.body.get("stream") is not True or (not chat and request.body.get("store") is not False)
            or request.body.get("model") not in (call.requested_model, call.effective_model if chat else model)
            or request.body.get("tool_choice") not in (None, "auto", "none")
            or any(request.body.get(key) is not None for key in ("previous_response_id", "conversation", "prompt"))):
        return None
    source_inputs: list[object] = []
    if chat:
        if task_read is not None:
            prefix = _chat_task_request(request, prompt, task_read)
            if prefix is None:
                return None
            source_inputs = prefix
        elif not _chat_request(request, prompt, prior_text):
            return None
    else:
        output_format = as_dict(request.body.get("text")).get("format")
        if output_format is not None and as_dict(output_format).get("type") != "text":
            return None
        inputs = as_list(request.body.get("input"))
        if reads:
            if len(inputs) != 1 + 2 * len(reads) or (sequential and request.body.get("parallel_tool_calls") is not False):
                return None
            declarations = [as_dict(tool) for tool in as_list(request.body.get("tools"))]
            if (sum(tool.get("name") == "task_get" for tool in declarations) != 1
                    or any(tool.get("type") != "function" for tool in declarations) or request.body.get("tool_choice") == "none"):
                return None
            for index, read in enumerate(reads):
                requested, returned = (as_dict(item) for item in inputs[1 + 2 * index:3 + 2 * index])
                if (not _task_call_item(requested, read, wire_input=True)
                        or (sequential and requested.get("id") != read["item_id"])
                        or returned.keys() != {"type", "call_id", "output"} or returned.get("type") != "function_call_output"
                        or returned.get("call_id") != read["call_id"] or not _encoded_value(returned.get("output"), read["result"])):
                    return None
            source_inputs = inputs
            inputs = inputs[:1]
        if len(inputs) != len(prior_text) + 1:
            return None
        tools = request.body.get("tools")
        if prior_text and (
            inputs[:-1] != [{"role": "assistant" if position % 2 else "user", "content": content}
                           for position, content in enumerate(prior_text)]
            or (tools is not None and (not isinstance(tools, list)
                                      or any(as_dict(tool).get("type") != "function" for tool in tools)))
        ):
            return None
        user = as_dict(inputs[-1])
        if (user.get("role") != "user" or user.get("type") not in (None, "message")
                or user.get("content") not in (prompt, [{"type": "input_text", "text": prompt}])):
            return None
    [attempt] = journal.attempts
    result = attempt.result
    if (attempt.status != "completed" or attempt.id != call.inference_attempt_id or attempt.call_ids != [call.id]
            or result is None or not result.success or result.cost != call.cost or result.result != text
            or ((sequential or (chat and reads)) and result.usage != call_usage(call))
            or result.tools_used or result.structured_output is not None
            or any(message.type != "text" or not message.success for message in result.messages)
            or result.metadata.get("llm_call_id") != str(call.id)):
        return None
    if (chat or prior_text or reads) and not await _verify_chat_wire(inference_id, attempt.id, call.id,
            provider_response_id=provider_response_id, model=model, text=text, item_id=item_id):
        return None
    if reads:
        proven: list[AIResult] = []
        for index, read in enumerate(reads):
            # Compare the entire original request for each link. The middle
            # request must consume exactly the first receipt before adding its own.
            previous = await _prove_original_chat_read(
                calls[index], calls[index + 1], request, read, source_inputs if chat else source_inputs[:1 + 2 * index],
                started, sequential=sequential, model=model,
            )
            if previous is None:
                return None
            proven.append(previous)
        result = result.model_copy(deep=True)
        for previous in reversed(proven):
            result.cost += previous.cost
            result.usage = previous.usage.merged(result.usage)
            result.execution_time += previous.execution_time
        if sequential:
            result.metadata["source_task_read_call_ids"] = [str(previous.id) for previous in calls[:-1]]
        else:
            result.metadata["source_task_read_call_id"] = str(calls[0].id)
    return result
