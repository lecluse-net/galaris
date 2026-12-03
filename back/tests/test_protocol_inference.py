import asyncio
import json
from contextlib import aclosing
from uuid import UUID
from uuid import uuid4
from types import SimpleNamespace
from unittest.mock import AsyncMock

import httpx
from httpx import AsyncClient
from fastapi import FastAPI
import pytest
from pydantic_ai import Agent
from sqlalchemy import select

from app.llm import protocol_inference
from app.llm import LLMProvider
from app.llm.facade import read_inference, stream_inference, control_inference, llm_call_accounting
from app.llm.models import LLMInference, LLMInferenceAttempt, LLMCall
from app.llm.pydantic_ai_utils import build_model_for_llm
from tests import test_inference_lifecycle as lifecycle

runtime = lifecycle.runtime
state = lifecycle.state


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_error", "error_type"), [
    ({"code": 529}, "overloaded_error"),
    ({"type": "overloaded_error"}, "overloaded_error"),
    ({"message": "Our servers are currently overloaded. Synthetic private provider detail"}, "overloaded_error"),
    ({"code": 504}, "timeout_error"),
])
async def test_anthropic_stream_preserves_provider_error_through_durable_proxy(runtime, provider_error, error_type):
    from app.llm.anthropic_service import AnthropicStreamTranslator, translate_proxy_stream
    from app.llm.contracts import ProtocolInferenceRequest

    db, llm, requests, mode = runtime
    mode.update(concurrent=True, sse_error={"message": "Synthetic private provider detail", **provider_error})
    request = ProtocolInferenceRequest(
        llm_id=llm.id, prompt="Synthetic greeting", protocol="chat", purpose="lab.mechanism_run",
        body={"model": llm.code, "stream": True, "messages": [{"role": "user", "content": "Synthetic greeting"}]},
    )
    response = await protocol_inference.protocol_response(request)
    translator = AnthropicStreamTranslator(model=llm.code, input_tokens=10)
    events = [event async for event in translate_proxy_stream(response, translator)]
    assert any('"text":"Bon"' in event for event in events)
    [error] = [event for event in events if event.startswith("event: error\n")]
    assert f'"type":"{error_type}"' in error
    assert "Synthetic private provider detail" not in error
    assert not any(event.startswith("event: message_stop\n") for event in events)
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert call.status == "error" and len(requests) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("managed_deep", [False, True], ids=["standard", "managed-deep"])
async def test_live_protocol_delivers_text_and_supervision_before_provider_finishes(runtime, monkeypatch, managed_deep):
    from app.llm import llm_call_service
    from app.llm.contracts import ProtocolInferenceRequest

    db, llm, _, mode = runtime
    session_id = None
    agent_id = None
    if managed_deep:
        from app.chat.tests.test_native_facade import _scope
        from app.conversation.models import DeepSession
        from app.messenger import create_internal_room

        agent, owner, _ = await _scope(db)
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        session = DeepSession(room_id=room.id, agent_id=agent.id, requester_user_id=owner.id,
                              driver_code="openai_messages", target={})
        db.add(session)
        await db.commit()
        session_id, agent_id = session.id, agent.id
    finish = asyncio.Event()
    mode.update(concurrent=True, partial_gate=finish)
    progress = asyncio.Event()
    emitted = []

    async def receive(subject, action, data, _room):
        if subject == "llm_call" and action == "progress":
            emitted.append(data)
            if data["response_text"].get("append") or data["response_text"].get("replace"):
                progress.set()

    monkeypatch.setattr(llm_call_service.websocket, "emit", receive)
    monkeypatch.setattr(llm_call_service.websocket, "has_event_interest", lambda *_args, **_kwargs: True)
    request = ProtocolInferenceRequest(
        llm_id=llm.id, prompt="Synthetic greeting", purpose="lab.mechanism_run",
        agent_id=agent_id, deep_session_id=session_id, managed_runtime_request=managed_deep,
        protocol="chat", body={"model": llm.code, "stream": True,
            "messages": [{"role": "user", "content": "Synthetic greeting"}]},
    )
    response = await asyncio.wait_for(protocol_inference.protocol_response(request), 10)
    iterator = response.body_iterator
    chunks = []
    try:
        async with asyncio.timeout(3):
            while not any(b"Bon" in chunk for chunk in chunks):
                chunks.append(await anext(iterator))
        assert not finish.is_set()
        key = UUID(response.headers["X-Galaris-Inference-Id"])
        async with aclosing(stream_inference(key)) as events:
            async with asyncio.timeout(2):
                async for event in events:
                    if event.message is not None and event.message.type == "text":
                        assert event.message.content == "Bon"
                        break
                else:
                    pytest.fail("The message stream ended before delivering partial text.")
        await asyncio.wait_for(progress.wait(), 2)
        assert emitted and not finish.is_set()
        if managed_deep:
            async with lifecycle.get_db_session() as observer:
                call = await observer.scalar(select(LLMCall).where(LLMCall.deep_session_id == session_id))
                assert call is not None and call.task_id is None and call.conversation_round_id is None
    finally:
        finish.set()
        async for _ in iterator:
            pass


@pytest.mark.asyncio
async def test_closing_transport_stops_its_producer_before_closing_the_response(monkeypatch):
    from starlette.responses import StreamingResponse
    from app.llm import protocol_inference

    stopped = asyncio.Event()
    producers = []

    async def body():
        producers.append(asyncio.current_task())
        try:
            while True:
                yield b"x" * 65536
        finally:
            stopped.set()

    async def journal(*_args):
        pass

    monkeypatch.setattr(protocol_inference, "_wire", journal)
    transport = protocol_inference._WireStream(StreamingResponse(body()), None)
    iterator = transport.__aiter__()
    try:
        assert len(await anext(iterator)) == 65536
        # HTTPX closes its stream even when its byte iterator is suspended at
        # yield. That close must join the producer before closing the source.
        await transport.aclose()
        assert stopped.is_set()
        assert len(producers) == 1 and producers[0].done()
    finally:
        await iterator.aclose()


@pytest.mark.asyncio
@pytest.mark.parametrize("large_unicode", [False, True])
async def test_protocol_transport_batches_journal_writes_and_preserves_response(runtime, record_property, large_unicode):
    import base64
    from app.llm.contracts import ProtocolInferenceRequest
    from app.llm.facade import start_inference
    from app.llm.models import LLMCallEvent

    _, llm, requests, mode = runtime
    mode["concurrent"] = True
    expected = "é" * 50000 if large_unicode else "Bonjour !"
    mode["outputs"] = [expected]
    request = ProtocolInferenceRequest(
        llm_id=llm.id, prompt="Synthetic greeting", purpose="lab.mechanism_run",
        protocol="chat", body={"model": llm.code, "stream": True,
            "messages": [{"role": "user", "content": "Synthetic greeting"}]},
    )
    key = await start_inference(request)
    saved = await state(key, "completed")
    assert saved.attempts[-1].result.result == expected
    events = [item async for item in stream_inference(key)]
    assert events[-1].kind == "result" and sum(item.kind == "result" for item in events) == 1
    async with lifecycle.get_db_session() as db:
        wire = list(await db.scalars(select(LLMCallEvent.payload).join(LLMCall).where(
            LLMCall.inference_attempt_id == saved.attempts[-1].id,
            LLMCallEvent.payload["kind"].astext == "wire",
        ).order_by(LLMCallEvent.sequence)))
    chunks = [item for item in wire if item["wire"].get("phase") == "chunk"]
    record_property("transport_chunk_commits", len(chunks))
    assert len(requests) == 1
    # A byte bound is a resource contract; splitting must preserve Unicode and
    # SSE framing even when a provider delivers a very large single fragment.
    assert all(len(base64.b64decode(item["wire"]["data"])) <= 65536 for item in chunks)
    if not large_unicode:
        assert len(chunks) <= 2, f"Transport journal commits for one fast synthetic stream: {len(chunks)}"


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
@pytest.mark.parametrize("streaming,outcome", [(False, "busy"), (True, "busy"), (True, "silent"), (True, "terminal")])
async def test_one_call_deadline_closes_provider_and_preserves_terminal_outcome(
    runtime, monkeypatch, protocol, streaming, outcome,
):
    from core.params import runtime_settings
    from app.llm.contracts import ProtocolInferenceRequest
    from app.llm.facade import start_inference

    _, llm, _, _ = runtime
    # The real journal and cold Responses parsing also consume the call budget.
    # Leave room for multiple provider fragments under coverage before expiry.
    monkeypatch.setitem(runtime_settings.__dict__, "LLM_CALL_TIMEOUT_MINUTES", 0.05)
    closed = asyncio.Event()
    chunks = []

    class EndlessProvider(httpx.AsyncByteStream):
        async def __aiter__(self):
            while True:
                if outcome == "silent":
                    await asyncio.Event().wait()
                await asyncio.sleep(0.02)
                chunks.append(True)
                event = ({"id": "synthetic", "object": "chat.completion.chunk", "created": 1,
                          "choices": [{"index": 0, "delta": {"reasoning_content": "Still considering. "}}]}
                         if protocol == "chat" else
                         {"type": "response.reasoning_summary_text.delta", "item_id": "thought",
                          "output_index": 0, "summary_index": 0, "delta": "Still considering. "})
                yield f"data: {json.dumps(event)}\n\n".encode()
                if outcome == "terminal":
                    terminal = ({"id": "synthetic", "object": "chat.completion.chunk", "created": 1,
                                 "model": llm.code, "choices": [{"index": 0,
                                     "delta": {"content": "Finished."}, "finish_reason": "stop"}]}
                                if protocol == "chat" else
                                {"type": "response.completed", "response": {
                                    "id": "synthetic", "object": "response", "created_at": 1,
                                    "model": llm.code, "status": "completed", "output": [{
                                        "id": "answer", "type": "message", "role": "assistant",
                                        "status": "completed", "content": [{"type": "output_text",
                                            "text": "Finished.", "annotations": []}],
                                    }],
                                }})
                    yield f"data: {json.dumps(terminal)}\n\n".encode()
                    await asyncio.Event().wait()

        async def aclose(self):
            closed.set()

    provider_http(monkeypatch, lambda request: httpx.Response(
        200, stream=EndlessProvider(), headers={"content-type": "text/event-stream"},
    ))
    body = {"model": llm.code, "stream": streaming}
    body.update({"messages": [{"role": "user", "content": "Synthetic question"}]} if protocol == "chat"
                else {"input": "Synthetic question"})
    key = await start_inference(ProtocolInferenceRequest(
        llm_id=llm.id, prompt="Synthetic question", purpose="lab.mechanism_run", protocol=protocol, body=body,
    ))
    succeeded = outcome == "terminal"
    finished = await state(key, "completed" if succeeded else "failed")
    await asyncio.wait_for(closed.wait(), 2)
    if outcome == "busy":
        assert len(chunks) >= 2
    assert len(finished.attempts) == 1
    async with lifecycle.get_db_session() as db:
        call = await db.get(LLMCall, finished.attempts[0].call_ids[0])
        assert call.status == ("completed" if succeeded else "error")
        assert call.completed_at is not None
        if succeeded:
            assert not call.error
            assert call.response_text == "Finished."
        else:
            assert "absolute limit" in call.error
        if streaming and outcome != "silent":
            assert call.reasoning
    events = [event async for event in stream_inference(key)]
    assert sum(event.kind == "result" for event in events) == 1
    assert events[-1].result.success is succeeded


def provider_http(monkeypatch, handler):
    class ProviderClient(AsyncClient):
        def __init__(self, **kwargs):
            super().__init__(**kwargs, transport=httpx.MockTransport(handler))
    monkeypatch.setattr(protocol_inference.proxy_service.httpx, "AsyncClient", ProviderClient)


@pytest.mark.asyncio
@pytest.mark.parametrize("status", [200, 400])
async def test_responses_compaction_keeps_opaque_result_without_a_codec(runtime, monkeypatch, status):
    from app.llm import legacy_protocol_decoder
    from core.native_runtime import RuntimeFeature

    db, llm, _, _ = runtime
    select_binary = protocol_inference.runtime_binary
    monkeypatch.setattr(protocol_inference, "runtime_binary", lambda feature: (
        None if feature is RuntimeFeature.DURABLE_PROTOCOL_CODEC else select_binary(feature)
    ))

    async def reject_legacy_decoder(*args, **kwargs):
        pytest.fail("Responses compaction does not require the legacy model decoder.")

    monkeypatch.setattr(legacy_protocol_decoder, "decode_protocol", reject_legacy_decoder)
    response_body = (
        {"id": "synthetic-compaction", "object": "response.compaction", "output": [
            {"type": "compaction", "id": "synthetic-item", "encrypted_content": "opaque-synthetic-contents"},
        ]}
        if status == 200 else {"error": {"message": "Synthetic compaction rejected", "code": "unsupported_input"}}
    )
    sent = []

    def upstream(request):
        assert request.url.path.endswith("/responses/compact")
        sent.append(json.loads(request.content))
        return httpx.Response(status, json=response_body)

    provider_http(monkeypatch, upstream)
    payload = {"model": llm.code, "input": "Synthetic context to compact"}
    response = await protocol_inference.proxy_responses(payload, operation="compact", task_id=None)
    assert response.status_code == status and json.loads(response.body) == response_body
    assert len(sent) == 1 and sent[0]["input"] == payload["input"]

    key = UUID(response.headers["x-galaris-inference-id"])
    events = [event async for event in stream_inference(key)]
    [terminal] = [event.result for event in events if event.kind == "result"]
    assert terminal.success is (status == 200)
    if status == 200:
        assert json.loads(terminal.result) == response_body
    else:
        # A failed inference reconstructs its output from committed model fragments.
        assert terminal.result == "" and not terminal.messages
    [call] = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert call.status == ("completed" if status == 200 else "error")
    assert json.loads(call.raw_response) == response_body


@pytest.mark.asyncio
@pytest.mark.parametrize("with_summary", [False, True])
@pytest.mark.parametrize("persistent", [False, True])
async def test_raw_responses_reasoning_closes_provider_and_guides_bounded_recovery(
    runtime, monkeypatch, responses_sse, with_summary, persistent,
):
    """Preserve provider cancellation and journaling under the guided recovery contract."""
    from app.agent import facade
    from app.agent.contracts import (
        AgentEvent, AgentRunRequest, AgentSnapshot, ExecutionResult, ResolvedModel,
    )
    from app.harness.runtime import Agent as HarnessAgent
    from app.agent.models import Agent as AgentRecord, Title
    from core.user.models import User

    db, llm, _, _ = runtime
    llm.provider = (await db.scalars(select(LLMProvider).where(
        LLMProvider.catalog_code == "openrouter",
    ))).one()
    llm.llm_name = "synthetic/reasoning-worker"
    title = Title(label=f"Reasoning test {uuid4().hex}", gender="X")
    owner = User(email=f"reasoning-{uuid4().hex}@example.test", hashed_password="unused-synthetic-hash")
    db.add_all([title, owner])
    await db.flush()
    actor = AgentRecord(user_id=owner.id, title_id=title.id, first_name="Alice", last_name="Martin", code=f"reasoning-{uuid4().hex}")
    db.add(actor)
    await db.commit()
    closed = []
    generated = []
    requests = []
    pattern = "Review the synthetic record. Proceed. "

    class RawReasoningStream(httpx.AsyncByteStream):
        def __init__(self, index):
            self.index = index

        async def __aiter__(self):
            if self.index == 0 or persistent:
                initial = {"id": "synthetic-thought", "type": "reasoning", "summary": []}
                events = [{"type": "response.output_item.added", "output_index": 0, "item": initial}]
                if with_summary:
                    events.append({"type": "response.reasoning_summary_text.delta", "item_id": initial["id"],
                        "output_index": 0, "summary_index": 0, "delta": "Reviewing a synthetic record."})
                for event in events:
                    yield f"data: {json.dumps(event)}\n\n".encode()
                for _ in range(40):
                    generated[self.index].append(True)
                    yield f"data: {json.dumps({'type': 'response.reasoning_text.delta', 'item_id': initial['id'], 'output_index': 0, 'content_index': 0, 'delta': pattern})}\n\n".encode()
                    await asyncio.sleep(0.01)
            terminal = {"type": "response.completed", "response": {
                "id": "synthetic-response", "object": "response", "created_at": 1,
                "model": llm.llm_name, "status": "completed", "output": [{
                    "id": "synthetic-answer", "type": "message", "role": "assistant",
                    "status": "completed", "content": [{"type": "output_text", "text": "Finished.", "annotations": []}],
                }],
            }}
            yield responses_sse(terminal["response"]).encode()

        async def aclose(self):
            closed[self.index].set()

    def upstream(request):
        if request.method == "GET":
            return httpx.Response(200, json={"data": [{"id": llm.llm_name,
                "context_length": 131072, "top_provider": {"max_completion_tokens": 16384}}]})
        body = json.loads(request.content)
        if requests:
            assert closed[-1].is_set()
            history = json.dumps(body.get("input"), ensure_ascii=False)
            assert "Change approach" in history
            assert pattern.strip() not in history
        requests.append(body)
        closed.append(asyncio.Event())
        generated.append([])
        return httpx.Response(200, stream=RawReasoningStream(len(requests) - 1), headers={"content-type": "text/event-stream"})

    provider_http(monkeypatch, upstream)
    agent = HarnessAgent(llm)
    await agent.init()

    class RuntimeDriver:
        async def stream(self, request):
            async with aclosing(agent.run(request.objective)) as messages:
                async for message in messages:
                    yield AgentEvent.from_message(message)
            yield AgentEvent.from_result(ExecutionResult(
                prompt=request.objective, result=agent.error or agent.terminal_output or "",
                success=not bool(agent.error),
            ))

    monkeypatch.setattr(facade, "create_driver", lambda _spec: RuntimeDriver())
    request = AgentRunRequest(
        run_id=uuid4(), task_id=None, driver_code="internal", effort="standard",
        agent=AgentSnapshot(id=actor.id, code=actor.code, first_name="Alice", last_name="Martin", driver_code="internal"),
        objective="Review a synthetic record.",
        model=ResolvedModel(id=llm.id, code=llm.code, model_name=llm.llm_name, label="Synthetic", requested_effort="standard"),
    )
    async with aclosing(facade.stream(request)) as stream:
        events = [event async for event in stream]
    assert len(requests) == (3 if persistent else 2)
    assert agent.reasoning_recoveries == (2 if persistent else 1)
    assert sum(event.kind == "result" for event in events) == 1
    assert events[-1].result.success is (not persistent)
    if not persistent:
        assert events[-1].result.result == "Finished."
    calls = list(await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id).order_by(LLMCall.started_at)))
    assert len(calls) == len(requests)
    for index, call in enumerate(calls):
        await asyncio.wait_for(closed[index].wait(), 5)
        if index == 0 or persistent:
            assert len(generated[index]) < 40
            assert call.status == "cancelled"
            assert pattern.strip() in call.reasoning
            attempt = await db.get(LLMInferenceAttempt, call.inference_attempt_id)
            assert attempt is not None
            journal = await read_inference(attempt.inference_id)
            assert journal.status == "stopped"
            assert len(journal.attempts) == 1
            assert any(pattern.strip() in message.content for message in journal.attempts[0].result.messages)
        else:
            assert call.status == "completed"


@pytest.mark.asyncio
@pytest.mark.parametrize("streaming", [False, True])
async def test_failed_responses_tool_call_cannot_become_a_successful_plan(
    runtime, monkeypatch, responses_sse, streaming,
):
    from app.llm.contracts import ProtocolInferenceRequest
    from app.llm.facade import start_inference

    _, llm, _, _ = runtime
    terminal = {
        "id": "synthetic-failed-plan", "object": "response", "created_at": 1,
        "model": llm.llm_name, "status": "failed",
        "error": {"code": "server_error", "message": "Synthetic upstream planning failure"},
        "output": [{"id": "synthetic-call", "type": "function_call", "status": "incomplete",
                    "call_id": "synthetic-plan", "name": "final_result", "arguments": "{}"}],
    }
    stream = responses_sse(terminal).replace('"type": "response.completed"', '"type": "response.failed"')
    provider_http(monkeypatch, lambda request: httpx.Response(
        200, headers={"content-type": "text/event-stream"} if streaming else {},
        content=stream if streaming else json.dumps(terminal),
    ))
    key = await start_inference(ProtocolInferenceRequest(
        llm_id=llm.id, prompt="Process each synthetic record completely.",
        purpose="lab.mechanism_run", protocol="responses",
        body={"model": llm.code, "stream": streaming, "input": "Plan the synthetic collection."},
    ))
    async with asyncio.timeout(10):
        while (finished := await read_inference(key)).status not in {"completed", "failed"}:
            await asyncio.sleep(0.02)
    assert finished.status == "failed"
    events = [event async for event in stream_inference(key)]
    assert sum(event.kind == "result" for event in events) == 1
    assert not events[-1].result.success
    async with lifecycle.get_db_session() as db:
        call = await db.get(LLMCall, finished.attempts[0].call_ids[0])
        assert call.status == "error"
        assert "Synthetic upstream planning failure" in call.error
        assert json.loads(call.raw_response)["status"] == "failed"


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
async def test_agent_uses_published_output_capacity_instead_of_provider_default(runtime, monkeypatch, protocol, responses_sse):
    """An executor can finish when the provider's implicit reasoning budget is too small."""
    db, llm, _, _ = runtime
    llm.provider = (await db.scalars(select(LLMProvider).where(
        LLMProvider.catalog_code == "openrouter",
    ))).one()
    llm.llm_name = "synthetic/long-worker"
    await db.commit()
    sent = []

    def upstream(request):
        if request.method == "GET":
            return httpx.Response(200, json={"data": [{
                "id": llm.llm_name, "context_length": 131072,
                "top_provider": {"max_completion_tokens": 16384},
            }]})
        body = json.loads(request.content)
        sent.append(body)
        enough = body.get("max_tokens" if protocol == "chat" else "max_output_tokens", 512) == 16384
        if protocol == "responses":
            assert enough
            return httpx.Response(200, headers={"content-type": "text/event-stream"}, content=responses_sse({
                "id": "response-capacity", "object": "response", "created_at": 1,
                "model": llm.llm_name, "status": "completed", "output": [{
                    "id": "answer", "type": "message", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "Migration checked.", "annotations": []}],
                }],
            }))
        chunk = {"id": "chat-capacity", "object": "chat.completion.chunk", "created": 1,
            "model": llm.llm_name, "choices": [{"index": 0,
                "delta": {"content": "Migration checked."} if enough else {},
                "finish_reason": "stop" if enough else "length"}]}
        return httpx.Response(200, headers={"content-type": "text/event-stream"},
            content=f"data: {json.dumps(chunk)}\n\ndata: [DONE]\n\n")

    provider_http(monkeypatch, upstream)
    from app.llm.pydantic_ai_utils import InternalLLMChatModel, InternalLLMResponsesModel

    model_class = InternalLLMChatModel if protocol == "chat" else InternalLLMResponsesModel
    model = model_class(llm, durable=True)
    result = await Agent(model).run("Finish the synthetic migration.")
    assert result.output == "Migration checked."
    assert sent[0]["max_tokens" if protocol == "chat" else "max_output_tokens"] == 16384
    calls = (await db.scalars(select(LLMCall).where(LLMCall.llm_id == llm.id))).all()
    assert len(calls) == 1
    assert calls[0].finish_reason == "stop"


@pytest.mark.asyncio
@pytest.mark.parametrize("status,parameter,retries", [
    (400, "custom_option", 1), (422, "temperature", 1),
    (400, "messages", 0), (400, "max_tokens", 0), (429, "temperature", 0),
    (400, "service_tier", 0),
])
async def test_optional_parameter_rejection_is_best_effort_without_losing_requirements(
    runtime, monkeypatch, status, parameter, retries,
):
    _, llm, _, _ = runtime
    llm.provider = (await runtime[0].scalars(select(LLMProvider).where(
        LLMProvider.catalog_code == "openrouter",
    ))).one()
    if parameter == "service_tier":
        llm.provider = LLMProvider(name="Synthetic service tier", catalog_code="openai-api",
            provider_type="openai_compatible", base_url="https://api.openai.com/v1", is_active=True)
    await runtime[0].commit()
    sent = []
    def upstream(request):
        body = json.loads(request.content)
        sent.append(body)
        if len(sent) == 1:
            return httpx.Response(status, json={"error": {
                "code": "unsupported_parameter", "param": parameter, "message": "Unsupported option",
            }}, headers={"Retry-After": "12"})
        return httpx.Response(200, json={"id": "chat-test", "object": "chat.completion",
            "created": 1, "model": "opaque", "choices": [{"index": 0,
            "message": {"role": "assistant", "content": "Bonjour !"}, "finish_reason": "stop"}]})
    provider_http(monkeypatch, upstream)
    body = {"model": llm.code, "messages": [{"role": "user", "content": "Bonjour"}],
            "temperature": 0.4, "custom_option": True, "max_tokens": 50, "service_tier": "priority"}
    response = await protocol_inference.proxy_chat_completion(body, task_id=None)
    assert response.status_code == (200 if retries else status)
    assert len(sent) == retries + 1
    assert sent[-1]["messages"] == body["messages"]
    assert sent[-1].get("max_tokens", sent[-1].get("max_completion_tokens")) == 50
    if parameter == "service_tier":
        assert sent[-1]["service_tier"] == "priority"
    saved = await read_inference(UUID(response.headers["x-galaris-inference-id"]))
    assert saved.status == ("completed" if retries else "failed")
    if retries:
        assert parameter not in sent[-1]
        assert saved.attempts[-1].result.messages[-1].content == "Bonjour !"
    else:
        assert response.headers["retry-after"] == "12"


@pytest.mark.asyncio
@pytest.mark.parametrize("parameter,retry", [
    ("reasoning.effort", True), ("custom_options.level", True),
    ("reasoning.max_tokens", False), ("reasoning", False), ("text.format", False),
])
async def test_nested_optional_parameter_rejection_preserves_schema_and_reasoning_budget(
    runtime, monkeypatch, parameter, retry,
):
    _, llm, _, _ = runtime
    llm.provider = (await runtime[0].scalars(select(LLMProvider).where(
        LLMProvider.catalog_code == "openrouter",
    ))).one()
    await runtime[0].commit()
    sent = []

    def upstream(request):
        sent.append(json.loads(request.content))
        if len(sent) == 1:
            return httpx.Response(400, json={"error": {
                "code": "unsupported_parameter", "param": parameter,
            }})
        return httpx.Response(200, json={"id": "response-nested", "object": "response",
            "created_at": 1, "model": "opaque", "status": "completed", "output": [{
                "id": "answer", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": "{}", "annotations": []}],
            }]})

    provider_http(monkeypatch, upstream)
    output_format = {"type": "json_schema", "name": "Answer", "schema": {"type": "object"}}
    response = await protocol_inference.proxy_responses({
        "model": llm.code, "input": "Réponds.", "reasoning": {"effort": "high", "max_tokens": 100},
        "text": {"verbosity": "low", "format": output_format},
        "custom_options": {"level": "high"},
    }, task_id=None)
    assert response.status_code == (200 if retry else 400)
    assert len(sent) == (2 if retry else 1)
    assert sent[-1]["reasoning"]["max_tokens"] == 100
    assert sent[-1]["text"]["format"] == output_format
    if retry:
        root, leaf = parameter.split(".")
        assert leaf not in sent[-1][root]


@pytest.mark.asyncio
@pytest.mark.parametrize("model_name", ["opaque-deployment", "arbitrary/opaque-deployment"])
@pytest.mark.parametrize("refusal", [None, 400, 404, 422, 401, 429])
async def test_perplexity_protocol_comes_from_provider_response_and_preserves_durable_calls(
    runtime, monkeypatch, responses_sse, model_name, refusal,
):
    from pydantic_ai.exceptions import ModelHTTPError

    db, llm, _, _ = runtime
    llm.provider.catalog_code = "perplexity"
    llm.llm_name = model_name
    await db.commit()
    sent = []

    def upstream(request):
        body = json.loads(request.content)
        sent.append((request.url.path, body))
        assert body["stream"] is True
        assert body["model"] == model_name
        if request.url.path.endswith("/responses"):
            if refusal is not None:
                return httpx.Response(refusal, json={"error": {
                    "message": "Endpoint refused this request", "code": "invalid_request",
                }})
            return httpx.Response(200, content=responses_sse({
                "id": "response-opaque", "object": "response", "created_at": 1,
                "model": model_name, "status": "completed", "output": [{
                    "type": "message", "id": "answer", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "Bonjour !", "annotations": []}],
                }], "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            }), headers={"content-type": "text/event-stream"})
        chunk = {"id": "chat-opaque", "object": "chat.completion.chunk", "created": 1,
                 "model": model_name, "choices": [{"index": 0,
                 "delta": {"role": "assistant", "content": "Bonjour !"}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}}
        return httpx.Response(200, content=f"data: {json.dumps(chunk)}\n\ndata: [DONE]\n\n",
                              headers={"content-type": "text/event-stream"})

    provider_http(monkeypatch, upstream)
    model = await build_model_for_llm(llm, reasoning_effort="high", purpose="test.protocol")
    with llm_call_accounting() as accounting:
        if refusal in {401, 429}:
            with pytest.raises(ModelHTTPError) as error:
                await Agent(model).run("Dis bonjour.")
            assert error.value.status_code == refusal
        else:
            assert (await Agent(model).run("Dis bonjour.")).output == "Bonjour !"
    fallback = refusal in {400, 404, 422}
    assert len(sent) == (2 if fallback else 1)
    assert sent[0][0].endswith("/responses")
    if fallback:
        assert sent[1][0].endswith("/chat/completions")
        assert sent[1][1]["messages"][-1]["content"] == "Dis bonjour."
    keys = list(await db.scalars(select(LLMInference.id).order_by(LLMInference.created_at)))
    snapshots = [await read_inference(key) for key in keys]
    assert len(snapshots) == len(sent)
    assert [item.status for item in snapshots] == (
        ["failed", "completed"] if fallback else ["failed"] if refusal else ["completed"]
    )
    assert sum(item.cost for item in snapshots) == pytest.approx(accounting.cost)


@pytest.mark.asyncio
async def test_tool_loop_records_each_request_and_replay_never_executes_the_tool(runtime):
    db, llm, requests, mode = runtime
    mode.update(structured=True, outputs=['{}', 'Bonjour !', '{}'])
    executions = []
    model = await build_model_for_llm(llm, purpose="lab.mechanism_run")
    agent = Agent(model)

    @agent.tool_plain
    def inspect_workspace() -> str:
        executions.append(True)
        mode["structured"] = False
        return "Workspace ready"

    assert (await agent.run("Inspecte puis réponds.")).output == "Bonjour !"
    assert executions == [True]
    keys = list(await db.scalars(select(LLMInference.id).order_by(LLMInference.created_at)))
    assert len(keys) == 2
    first = await read_inference(keys[0])
    assert any(message.tool_name == "inspect_workspace" for message in first.attempts[-1].result.messages)
    mode["structured"] = True
    replay = await control_inference(keys[0], "replay")
    await state(replay.replay_id, "completed")
    assert executions == [True]
    assert len(requests) == 3


@pytest.mark.asyncio
async def test_http_controls_enforce_scope_and_reconnect_to_durable_events(runtime, monkeypatch):
    from app.llm import call_router
    from app.llm import inference_execution as execution
    from app.llm import inference_store as store
    from tests.test_text_inference import request_for

    _, llm, requests, mode = runtime
    api = FastAPI()
    api.include_router(call_router.llm_api_router)
    key = await execution.transaction(lambda: store.create(request_for(llm)))
    base = f"/llm/openai/inferences/{key}"
    identity = SimpleNamespace(id=None, is_active=True)
    monkeypatch.setattr(call_router.user_service, "get_current_user", AsyncMock(return_value=identity))
    privilege = AsyncMock(return_value=False)
    monkeypatch.setattr(call_router, "check_privilege", privilege)
    scope = AsyncMock(return_value=SimpleNamespace(agent_ids=frozenset()))
    monkeypatch.setattr(call_router, "current_management_scope", scope)
    async with AsyncClient(transport=httpx.ASGITransport(app=api), base_url="http://test") as client:
        assert (await client.get(base)).status_code == 403
        privilege.return_value = True
        assert (await client.get(base)).status_code == 404
        assert (await client.post(base + "/commands", json={"action": "replay"})).status_code == 404
        scope.return_value = SimpleNamespace(agent_ids=None)
        assert (await client.get(base)).json()["status"] == "queued"
        command = {"action": "pause", "command_id": str(uuid4())}
        receipt = await client.post(base + "/commands", json=command)
        assert receipt.status_code == 200
        assert (await client.post(base + "/commands", json=command)).json() == receipt.json()
        assert (await client.get(base)).json()["status"] == "paused"
        assert requests == []
        mode["outputs"] = ["Bonjour !"]
        assert (await client.post(base + "/commands", json={"action": "resume"})).status_code == 200
        await execution.start()
        saved = await state(key, "completed")
        events = await client.get(base + "/events")
        lines = [json.loads(line.removeprefix("data: ")) for line in events.text.splitlines() if line.startswith("data: ")]
        assert lines[-1]["result"]["messages"][-1]["content"] == "Bonjour !"
        assert sum(item["kind"] == "result" for item in lines) == 1
        last = lines[-1]["sequence"]
        assert (await client.get(base + f"/events?after_sequence={last}")).text == ""
        assert (await client.get(base + f"/events?attempt_id={uuid4()}")).status_code == 404
        assert len(saved.attempts) == 2
        assert (await client.post("/llm/openai/inferences", json={
            **request_for(llm).model_dump(mode="json"), "task_id": str(uuid4()),
        })).status_code == 403


@pytest.mark.asyncio
async def test_public_openai_api_returns_the_same_durable_inference(runtime, monkeypatch):
    from app.llm import call_router

    _, llm, _, _ = runtime
    api = FastAPI()
    api.include_router(call_router.llm_api_router)
    monkeypatch.setattr(call_router, "_llm_api_auth", AsyncMock(return_value=None))
    response_body = {"model": llm.code, "messages": [{"role": "user", "content": "Bonjour"}], "stream": True}
    async with AsyncClient(transport=httpx.ASGITransport(app=api), base_url="http://test") as client:
        response = await client.post("/llm/openai/chat/completions", json=response_body)
    assert response.status_code == 200
    assert "data: [DONE]" in response.text
    saved = await read_inference(UUID(response.headers["x-galaris-inference-id"]))
    assert saved.request.body == response_body
    assert saved.status == "completed"


@pytest.mark.asyncio
@pytest.mark.parametrize("raw_reasoning", [False, True])
@pytest.mark.parametrize("streaming", [False, True])
async def test_stream_keeps_two_thoughts_fifteen_tools_and_one_answer_as_eighteen_messages(
    runtime, monkeypatch, responses_sse, raw_reasoning, streaming,
):
    _, llm, _, _ = runtime
    output = [{"type": "reasoning", "id": "thinking-first",
               "summary": [{"type": "summary_text", "text": "Première réflexion."}]}]
    output.extend({"type": "function_call", "id": f"tool-{index}", "call_id": f"call-{index}",
                   "name": "lookup", "arguments": json.dumps({"index": index}), "status": "completed"}
                  for index in range(15))
    output.extend([
        {"type": "reasoning", "id": "thinking-second",
         "summary": [{"type": "summary_text", "text": "Deuxième réflexion."}]},
        {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
         "content": [{"type": "output_text", "text": "Réponse finale.", "annotations": []}]},
    ])
    if raw_reasoning:
        for item in output:
            if item["type"] == "reasoning":
                item["content"] = [{"type": "reasoning_text", "text": item["summary"][0]["text"]}]
                item["summary"] = []
    terminal = {"id": "response-parts", "object": "response", "created_at": 1,
                "model": "opaque", "status": "completed", "output": output}
    provider_http(monkeypatch, lambda request: (
        httpx.Response(200, content=responses_sse(terminal), headers={"content-type": "text/event-stream"})
        if streaming else httpx.Response(200, json=terminal)
    ))
    response = await protocol_inference.proxy_responses(
        {"model": llm.code, "stream": streaming, "input": "Recherche puis réponds."}, task_id=None,
    )
    if streaming:
        async for _ in response.body_iterator:
            pass
    key = UUID(response.headers["x-galaris-inference-id"])
    events = [event async for event in stream_inference(key)]
    result = events[-1].result
    assert len(result.messages) == 18
    assert sum(message.tool_name == "lookup" for message in result.messages) == 15
    assert result.messages[0].content == "Première réflexion."
    assert result.messages[-2].content == "Deuxième réflexion."
    assert result.messages[-1].content == "Réponse finale."
    assert len({message.stream_id for message in result.messages}) == 18
    if streaming:
        assert len([event for event in events if event.kind == "message"]) > 18
    assert sum(event.kind == "result" for event in events) == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["chat", "responses"])
@pytest.mark.parametrize("delay", ["none", "terminal_journal", "provider_cleanup"])
async def test_sdk_models_use_durable_requests_without_changing_their_outputs(
    runtime, protocol, monkeypatch, delay,
):
    if delay == "terminal_journal":
        from app.llm import text_inference

        persist = text_inference.persist_events

        async def delayed_terminal(call_id, payloads):
            if any(payload["kind"] == "result" for payload in payloads):
                await asyncio.sleep(0.6)
            return await persist(call_id, payloads)

        monkeypatch.setattr(text_inference, "persist_events", delayed_terminal)
    elif delay == "provider_cleanup":
        from app.llm import llm_call_service

        finalize = llm_call_service.finalize_call

        async def delayed_cleanup(*args, **kwargs):
            # The SDK drains HTTP/1.1 after [DONE] while the same provider
            # iterator is still persisting its terminal trace.
            await asyncio.sleep(0.6)
            return await finalize(*args, **kwargs)

        monkeypatch.setattr(llm_call_service, "finalize_call", delayed_cleanup)
    db, llm, requests, _ = runtime
    if protocol == "responses":
        llm.provider.base_url = "https://api.openai.com/v1"
        await db.commit()
    model = await build_model_for_llm(llm, purpose="lab.mechanism_run")
    with llm_call_accounting() as accounting:
        result = await Agent(model, system_prompt="Réponds en français.").run("Dis bonjour.")
    assert result.output == "Bonjour !"
    assert len(requests) == 1
    key = await db.scalar(select(LLMInference.id))
    saved = await read_inference(key)
    assert saved.status == "completed"
    assert saved.request.protocol == protocol
    assert saved.request.sdk_request is True
    assert saved.cost == accounting.cost
    async with lifecycle.get_db_session() as session:
        call = await session.get(LLMCall, saved.attempts[-1].call_ids[0])
        assert call.status == "completed"
        assert call.completed_at is not None
        assert call.error is None
    assert requests[0]["stream"] is True
    events = [event async for event in stream_inference(key)]
    assert sum(event.kind == "result" for event in events) == 1
    assert events[-1].result.messages[-1].content == "Bonjour !"


@pytest.mark.asyncio
async def test_raw_protocol_stream_keeps_parameters_and_replays_without_a_harness(runtime, monkeypatch):
    from app.llm import inference_execution, inference_store
    from app.llm.contracts import ProtocolInferenceRequest
    from core.native_runtime import RuntimeFeature, runtime_binary

    assert runtime_binary(RuntimeFeature.INFERENCE_CURSOR) is not None

    async def reject_python_reader(*_args):
        pytest.fail("The provider wire stream used the legacy journal reader.")

    monkeypatch.setattr(inference_store, "read_wire_batch", reject_python_reader)
    db, llm, requests, mode = runtime
    mode.update(outputs=["Bonjour !", "Bonjour !"])
    body = {"model": llm.code, "stream": True,
            "messages": [{"role": "user", "content": "Dis bonjour."}],
            "custom_provider_option": {"value": 12}}
    response = await protocol_inference.proxy_chat_completion(body, task_id=None)
    data = b"".join([chunk async for chunk in response.body_iterator])
    assert b"data: [DONE]" in data
    assert requests[0]["custom_provider_option"] == {"value": 12}
    saved = await read_inference(UUID(response.headers["x-galaris-inference-id"]))
    assert saved.status == "completed"
    assert isinstance(saved.request, ProtocolInferenceRequest)
    await inference_execution.stop()
    result, retained = await protocol_inference.read_completed_protocol_stream(saved.id, saved.request)
    assert result.success and data == b"".join([chunk async for chunk in retained])
    assert len(requests) == 1

    replay = await control_inference(saved.id, "replay")
    repeated = await state(replay.replay_id, "completed")
    assert repeated.request == saved.request
    assert len(requests) == 2


@pytest.mark.asyncio
async def test_cancellation_before_headers_does_not_leave_a_running_call(runtime):
    db, llm, _, mode = runtime
    mode["gate"] = asyncio.Event()
    model = await build_model_for_llm(llm, purpose="lab.mechanism_run")
    consumer = asyncio.create_task(Agent(model).run("Dis bonjour."))
    async with asyncio.timeout(10):
        while not (key := await db.scalar(select(LLMInference.id))):
            await asyncio.sleep(0.02)
        stream = stream_inference(key)
        await anext(stream)
        consumer.cancel()
        with pytest.raises(asyncio.CancelledError):
            await consumer
        await stream.aclose()
    saved = await read_inference(key)
    assert saved.status == "stopped"
    assert saved.attempts[-1].result.messages
    assert (await db.scalar(select(LLMCall))).status != "running"
