"""Verify that transient media stays out of proxy traces and provider errors."""

import json
from uuid import uuid4

import httpx
import pytest
from fastapi.responses import StreamingResponse
from sqlalchemy import select

from app.llm.models import LLMCall
from app.llm.provider_errors import ProviderHTTPError
from app.llm.provider_models import LLM, LLMProvider
from app.llm.proxy_service import proxy_chat_completion, proxy_responses


_PRIVATE_TEXT = "Synthetic transient extraction, not a stored prompt"
_PRIVATE_IMAGE = "data:image/png;base64,c3ludGhldGljLWltYWdl"
_REFERENCE = "Prepared attachment: synthetic://sample"
_ANSWER = "Synthetic result"


def _wire_body(protocol, model, *, stream):
    if protocol == "chat":
        key, text_type = "messages", "text"
        image = {"type": "image_url", "image_url": {"url": _PRIVATE_IMAGE}}
    else:
        key, text_type = "input", "input_text"
        image = {"type": "input_image", "image_url": _PRIVATE_IMAGE}
    envelope = {"model": model, "stream": stream}
    physical = {**envelope, key: [{"role": "user", "content": [{"type": text_type, "text": _PRIVATE_TEXT}, image]}]}
    durable = {**envelope, key: [{"role": "user", "content": [{"type": text_type, "text": _REFERENCE}]}]}
    return key, physical, durable


def _sse(*payloads):
    return "".join(f"data: {json.dumps(payload)}\n\n" for payload in payloads)


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
@pytest.mark.parametrize("case", ["completion", "stream", "http-rejection", "stream-rejection", "transport-failure"])
async def test_proxy_keeps_attachment_materialization_out_of_request_and_error_traces(inference_db, protocol, case):
    provider = LLMProvider(
        name=f"synthetic-private-{uuid4()}", base_url="https://synthetic.example.test/v1",
        provider_type="openai_compatible", is_active=True,
    )
    llm = LLM(
        code=f"synthetic-private-{uuid4()}", label="Synthetic media", llm_name="synthetic-media", provider=provider,
    )
    inference_db.add(llm)
    await inference_db.commit()
    stream = case in {"stream", "http-rejection", "stream-rejection", "transport-failure"}
    key, physical, durable = _wire_body(protocol, llm.code, stream=stream)
    seen = []

    def upstream(request):
        body = json.loads(request.content)
        seen.append(body)
        assert body[key] == physical[key]
        assert body["stream"] is stream
        if case == "transport-failure":
            raise httpx.ReadError(f"Reflected: {_PRIVATE_TEXT} {_PRIVATE_IMAGE}", request=request)
        rejection = {"code": "invalid_request", "status": 429, "message": f"{_PRIVATE_TEXT} {_PRIVATE_IMAGE}"}
        if case == "http-rejection":
            return httpx.Response(422, json={"error": rejection, "request": body})
        if case == "stream-rejection":
            error = ({"error": rejection} if protocol == "chat" else
                     {"type": "response.failed", "response": {"status": "failed", "error": rejection, "input": body[key]}})
            return httpx.Response(200, content=_sse(error), headers={"content-type": "text/event-stream"})
        if protocol == "responses":
            completed = {
                "id": "synthetic-response", "status": "completed", "input": body[key], "instructions": _PRIVATE_TEXT,
                "output": [{
                    "id": "synthetic-message", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": _ANSWER, "annotations": []}],
                }],
                "usage": {"input_tokens": 4, "output_tokens": 2, "total_tokens": 6},
            }
            if not stream:
                return httpx.Response(200, json=completed)
            return httpx.Response(
                200, content=_sse({"type": "response.completed", "response": completed, "sequence_number": 0}),
                headers={"content-type": "text/event-stream"},
            )
        if not stream:
            return httpx.Response(200, json={
                "id": "synthetic-response", "request": body,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": _ANSWER}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6},
            })
        chat = _sse(
            {"id": "synthetic-response", "request": body,
             "choices": [{"index": 0, "delta": {"role": "assistant", "content": _ANSWER}, "finish_reason": None}]},
            {"id": "synthetic-response", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
             "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6}},
        ) + "data: [DONE]\n\n"
        return httpx.Response(200, content=chat, headers={"content-type": "text/event-stream"})

    async def perform():
        options = dict(
            task_id=None, llm_override=llm, route_executor_model=False,
            trace_request_body=durable, upstream_transport=httpx.MockTransport(upstream),
        )
        if protocol == "chat":
            return await proxy_chat_completion(physical, native_text_only=False, **options)
        return await proxy_responses(physical, **options)

    if case == "transport-failure":
        with pytest.raises(httpx.TransportError) as failure:
            await perform()
        relayed = str(failure.value)
    else:
        response = await perform()
        if case == "stream-rejection":
            assert isinstance(response, StreamingResponse)
            with pytest.raises(ProviderHTTPError) as failure:
                async for _ in response.body_iterator:
                    pass
            assert failure.value.status_code == 429
            relayed = str(failure.value)
        elif isinstance(response, StreamingResponse):
            relayed = "".join([chunk.decode() async for chunk in response.body_iterator])
        else:
            assert response.status_code == (422 if case == "http-rejection" else 200)
            relayed = bytes(response.body).decode()

    assert len(seen) == 1
    call = await inference_db.scalar(select(LLMCall).where(LLMCall.llm_id == llm.id))
    assert call is not None
    assert _REFERENCE in json.dumps(call.request_messages)
    assert _REFERENCE in call.prompt
    for data in (relayed, call.prompt, json.dumps(call.request_messages), call.system_prompt,
                 call.raw_response, call.error, call.response_text, call.reasoning, json.dumps(call.tool_calls)):
        assert _PRIVATE_TEXT not in (data or "")
        assert _PRIVATE_IMAGE not in (data or "")
    if case in {"completion", "stream"}:
        assert call.status == "completed" and call.response_text == _ANSWER
        assert call.upstream_request_id == "synthetic-response"
        assert call.total_tokens == 6 and _ANSWER in relayed
        assert (("synthetic-message" in call.raw_response) if protocol == "responses" else _ANSWER in call.raw_response)
    else:
        assert call.status == "error" and call.error and not call.raw_response
