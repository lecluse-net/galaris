"""Durable Hugging Face structured inference keeps the configured Responses option."""

import asyncio
import json
from uuid import uuid4

import pytest
from aiohttp import web
from pydantic import BaseModel
from sqlalchemy import select

from app.llm import LLM, LLMProvider, inference_execution
from app.llm.contracts import StructuredInferenceRequest
from app.llm.facade import (
    control_inference, inference_output_spec, prepare_inference, read_inference,
    register_inference_output, stream_inference,
)
from app.llm.models import LLMCall
from app.llm.structured_service import StructuredOutputRetry
from core import settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


class Count(BaseModel):
    count: int


def validate(value: Count) -> Count:
    if value.count < 3:
        raise StructuredOutputRetry("Count at least three synthetic entries.")
    return value


@pytest.mark.asyncio
@pytest.mark.parametrize(("mode", "truncation", "partial"), [
    ("tool", "disabled", False), ("prompted", "auto", False), ("tool", "disabled", True),
])
async def test_hugging_face_structured_truncation_uses_native_wire_and_keeps_each_receipt(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, mode, truncation, partial,
):
    monkeypatch.setattr(settings, "APP_ENV", "prod")
    db = inference_db
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "huggingface"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Hugging Face", catalog_code="huggingface")
    provider.provider_type = "openai_compatible"
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    llm = LLM(provider=provider, code=f"synthetic-{uuid4().hex}", llm_name="openai/gpt-oss-120b:groq",
              label="Synthetic structured deployment", cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.commit()
    output_contract = f"tests.synthetic-count.{uuid4()}/v1"
    register_inference_output(output_contract, Count, validator=validate)
    request = StructuredInferenceRequest(
        llm_id=llm.id, purpose="lab.mechanism_run", prompt="Count the synthetic entries.",
        system_prompt="Return a synthetic count.", parameters={"openai_truncation": truncation, "max_tokens": 128},
        output=inference_output_spec(output_contract, mode=mode), count_tokens_before_request=False,
        output_retries=1, request_limit=2,
    )
    sent = []

    async def generation(incoming):
        body = await incoming.json()
        sent.append((incoming.headers["Accept"], body))
        assert incoming.headers["Authorization"] == "Bearer synthetic-key"
        assert body["model"] == llm.llm_name and body["stream"] is True
        assert body.get("truncation") == truncation and body.get("max_output_tokens") == 128
        count = len(sent) + 1
        if mode == "tool" and not partial:
            [definition] = body["tools"]
            output = {"type": "function_call", "id": f"remote-output-{count}", "call_id": f"synthetic-count-{count}",
                      "name": definition["name"], "arguments": json.dumps({"count": count}), "status": "completed"}
        else:
            if not partial:
                assert not body.get("tools")
            output = {"type": "message", "id": f"remote-message-{count}", "role": "assistant", "status": "completed",
                      "content": [{"type": "output_text", "annotations": [],
                                   "text": '{"count":' if partial else json.dumps({"count": count})}]}
        wire = responses_sse({
            "id": f"synthetic-response-{count}", "object": "response", "model": llm.llm_name,
            "created_at": 1, "status": "completed", "output": [output],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        if partial:
            # Deliver a valid prefix, then disconnect before the terminal response.
            stop = next(frame for frame in wire.split("\n\n") if '"response.output_text.done"' in frame)
            wire = wire[:wire.index(stop)]
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", generation)
    runner = web.AppRunner(server)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            key = await prepare_inference(request)
            prepared = await read_inference(key)
            assert prepared.status == "prepared" and prepared.request.parameters == request.parameters
            assert sent == []
            await control_inference(key, "start")
            events = [event async for event in stream_inference(key)]
            snapshot = await read_inference(key)
            assert (await read_inference(key)).attempts == snapshot.attempts
    finally:
        await inference_execution.stop()
        await runner.cleanup()

    [attempt] = snapshot.attempts
    assert attempt.result is not None, snapshot
    assert events[-1].kind == "result" and events[-1].result == attempt.result
    calls = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id).order_by(LLMCall.started_at))).all()
    assert [row.id for row in calls] == attempt.call_ids
    if partial:
        assert snapshot.status == "failed" and attempt.result.structured_output is None
        assert len(calls) == len(sent) == 1
        assert any(event.message is not None and event.message.content == '{"count":' for event in events)
    else:
        assert snapshot.status == "completed", attempt.result.metadata
        assert attempt.result.structured_output == {"count": 3} and attempt.result.usage.requests == 2
        assert len(calls) == len(sent) == 2 and all(row.status == "completed" for row in calls)
        assert attempt.result.cost == pytest.approx(sum(row.cost for row in calls))
        assert "Count at least three synthetic entries." in json.dumps(sent[1][1]["input"])
        if mode == "tool":
            [feedback] = [item for item in sent[1][1]["input"] if item.get("type") == "function_call_output"]
            assert feedback["call_id"] == "synthetic-count-2"
        assert attempt.result.metadata.get("inference_backend") == "rust_structured"
        assert attempt.result.metadata["llm_call_ids"] == [str(row.id) for row in calls]
    assert prepared.request.rust_responses_truncation and not prepared.request.rust_generic_output
    assert all(accept == "text/event-stream" for accept, _ in sent)
