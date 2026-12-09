"""Synthetic output-tool cases shared by the Python and Rust parity runs."""

import json
import math
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

import httpx


CONTRACT = "galaris.process.binary-answer/v1"
TOOL_NAME = "final_result"
TOOL_DESCRIPTION = "The final response which ends this conversation"
VALID_PROMPT = "Evaluate the synthetic boolean condition."
INVALID_PROMPT = "Evaluate the synthetic condition with malformed provider output."


@dataclass(frozen=True)
class Case:
    prompt: str
    mode: str = "tool"
    request_limit: int | None = 1
    retries: int | None = 0
    calls: int = 1
    success: bool = False


CASES = (
    Case(VALID_PROMPT, success=True),
    Case(INVALID_PROMPT),
)
CORRECTION_CASES = (
    Case("Correct the synthetic decision tool call.", request_limit=2, retries=None, calls=2, success=True),
    Case("Check the synthetic decision tool call with one request.", retries=1),
    Case("Correct the synthetic JSON decision.", mode="prompted", request_limit=None, retries=3, calls=4, success=True),
    Case("Check the synthetic JSON decision with one request.", mode="prompted", retries=1),
    Case("Check the malformed synthetic JSON decision without correction.", mode="prompted"),
)
TOOL_CALL = "call_structured_parity"
INVALID_JSON = '{"decision":"true"}'


def _wire_schema() -> dict:
    return {
        "additionalProperties": False,
        "properties": {"decision": {"type": "boolean"}},
        "required": ["decision"],
        "type": "object",
    }


def _public_schema() -> dict:
    schema = _wire_schema()
    schema["title"] = "BinaryAnswer"
    schema["properties"]["decision"]["title"] = "Decision"
    return schema


def _text(content) -> str:
    if content is None:
        return ""
    if isinstance(content, str):
        return content
    return "".join(part["text"] for part in content if part.get("type") == "text")


def identify_case(body: dict) -> Case | None:
    prompts = [_text(message.get("content")) for message in body["messages"] if message["role"] == "user"]
    return next((case for case in (*CASES, *CORRECTION_CASES) if case.prompt in prompts), None)


def assert_wire(body: dict, case: Case, step: int, *, native: bool) -> None:
    assert body["stream"] is True
    assert 1 <= step <= case.calls
    if case.mode == "prompted":
        assert not body.get("tools"), body
        prompt = json.dumps(body["messages"])
        assert "decision" in prompt and "boolean" in prompt, body
        if step > 1:
            answer, correction = body["messages"][-2:]
            assert answer["role"] == "assistant", body
            assert json.loads(_text(answer["content"])) == {"decision": "true"}, body
            assert correction["role"] == "user" and _text(correction["content"]), body
        return
    [tool] = body["tools"]
    if native:
        assert body["tool_choice"] == {"type": "any"}
        assert tool["input_schema"] == _wire_schema()
        details = tool
    else:
        assert body["tool_choice"] == "required"
        assert tool["type"] == "function"
        details = tool["function"]
        assert details["parameters"] == _wire_schema()
        assert details["strict"] is True
    assert details["name"] == TOOL_NAME
    assert details["description"] == TOOL_DESCRIPTION
    if step == 2:
        # A correction is a tool response to the rejected call in the same model history.
        assert not native
        answer, correction = body["messages"][-2:]
        assert answer["role"] == "assistant", body
        [failed] = answer["tool_calls"]
        assert failed["id"] == correction["tool_call_id"] == TOOL_CALL, body
        assert failed["function"]["name"] == TOOL_NAME, body
        assert json.loads(failed["function"]["arguments"]) == {"decision": "true"}, body
        assert correction["role"] == "tool" and _text(correction["content"]), body


def _sse(data: dict, *, native: bool = False) -> bytes:
    prefix = f"event: {data['type']}\n" if native else ""
    return (prefix + "data: " + json.dumps(data) + "\n\n").encode()


def provider_events(
    body: dict,
    case: Case,
    step: int,
    *,
    native: bool,
    input_tokens: int,
    output_tokens: int,
) -> list[bytes]:
    # Split the JSON so the SDK must finish assembly before validating it.
    prefix = '{"decision":'
    suffix = "true}" if case.success and step == case.calls else INVALID_JSON[len(prefix):]
    if native:
        def event(event_type: str, **payload: Any) -> bytes:
            return _sse({"type": event_type, **payload}, native=True)

        return [
            event("message_start", message={
                "id": "msg_structured_parity", "type": "message", "role": "assistant",
                "content": [], "model": body["model"], "stop_reason": None,
                "stop_sequence": None,
                "usage": {"input_tokens": input_tokens, "output_tokens": 0},
            }),
            event("content_block_start", index=0, content_block={
                "type": "tool_use", "id": "toolu_structured_parity", "name": TOOL_NAME,
                "input": {},
            }),
            *(event("content_block_delta", index=0, delta={
                "type": "input_json_delta", "partial_json": fragment,
            }) for fragment in (prefix, suffix)),
            event("content_block_stop", index=0),
            event("message_delta", delta={"stop_reason": "tool_use", "stop_sequence": None},
                  usage={"output_tokens": output_tokens}),
            event("message_stop"),
        ]

    metadata = {
        "id": "chatcmpl-structured-parity", "object": "chat.completion.chunk",
        "created": 1, "model": body["model"],
    }

    def chunk(delta: dict, finish: str | None = None) -> bytes:
        return _sse({
            **metadata,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })

    if case.mode == "prompted":
        output = [chunk({"role": "assistant", "content": prefix}), chunk({"content": suffix}), chunk({}, "stop")]
    else:
        output = [
            chunk({"role": "assistant", "tool_calls": [{
                "index": 0, "id": TOOL_CALL, "type": "function",
                "function": {"name": TOOL_NAME, "arguments": prefix},
            }]}),
            chunk({"tool_calls": [{"index": 0, "function": {"arguments": suffix}}]}),
            chunk({}, "tool_calls"),
        ]
    return [
        *output,
        _sse({**metadata, "choices": [], "usage": {
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens,
        }}),
        b"data: [DONE]\n\n",
    ]


def verify(
    client: httpx.Client,
    llm_id: int,
    receive_event_stream: Callable[..., list[dict]],
    *,
    input_tokens: int,
    output_tokens: int,
    cost: float,
    include_corrections: bool,
) -> None:
    payload = {
        "schema_version": "galaris.structured-inference-request/v1",
        "llm_id": llm_id,
        "prompt": VALID_PROMPT,
        "purpose": "lab.mechanism_run",
        "parameters": {"max_tokens": 64},
        "count_tokens_before_request": False,
        "request_limit": 1,
        "output_retries": 0,
        "output": {"contract": CONTRACT, "json_schema": _public_schema(), "mode": "tool"},
    }
    changed = _public_schema()
    changed["properties"]["decision"]["type"] = "string"
    rejected = {**payload, "output": {**payload["output"], "json_schema": changed}}
    assert client.post("/inferences", json=rejected).status_code == 422

    for case in (*CASES, *CORRECTION_CASES) if include_corrections else CASES:
        submission = {
            **payload, "prompt": case.prompt, "request_limit": case.request_limit,
            "output": {**payload["output"], "mode": case.mode},
        }
        if case.retries is None:
            del submission["output_retries"]
        else:
            submission["output_retries"] = case.retries
        response = client.post("/inferences", json=submission)
        assert response.status_code == 202, response.text
        path = "/inferences/" + response.json()["id"]
        events = receive_event_stream(client, path)
        sequences = [event["sequence"] for event in events]
        assert sequences == sorted(set(sequences)), (case, events)
        assert sum(event["kind"] == "result" for event in events) == 1, events
        assert events[-1]["kind"] == "result"
        result = events[-1]["result"]
        snapshot = client.get(path).raise_for_status().json()
        assert snapshot["request"]["output"]["contract"] == CONTRACT
        assert snapshot["request"]["output"]["mode"] == case.mode
        assert snapshot["request"]["request_limit"] == case.request_limit
        assert snapshot["request"].get("output_retries") == case.retries
        assert len(snapshot["attempts"]) == 1
        assert len(snapshot["attempts"][0]["call_ids"]) == case.calls, (case, snapshot)
        assert snapshot["attempts"][0]["result"] == result
        assert receive_event_stream(client, path, after_sequence=events[-1]["sequence"]) == []
        assert result["usage"]["input_tokens"] == input_tokens * case.calls
        assert result["usage"]["output_tokens"] == output_tokens * case.calls
        assert result["usage"]["requests"] == case.calls
        assert math.isclose(result["cost"], cost * case.calls, abs_tol=1e-10)
        if case.success:
            assert snapshot["status"] == "completed", (snapshot, events)
            assert result["success"]
            assert result["structured_output"] == {"decision": True}
            assert json.loads(result["result"]) == result["structured_output"]
        else:
            assert snapshot["status"] == "failed", (snapshot, events)
            assert not result["success"]
            assert result["structured_output"] is None
            error = result["metadata"]["error"]
            if case.retries:
                assert error.startswith(f"The next request would exceed the request_limit of {case.request_limit}"), (case, result)
            else:
                assert error == "Exceeded maximum output retries (0)", (case, result)
