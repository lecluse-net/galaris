"""A human can complete the waiting inputs of a registered Process from Chat."""

import asyncio
import json
from uuid import uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import controller, scheduler
from app.conversation.models import ConversationRound
from app.conversation.service import claim_next_round
from app.conversation.tests.process_fixtures import workflow
from app.harness import conversation as harness
from app.llm import LLM, LLMCallPurpose, LLMProvider, LlmProfile
from app.llm.facade import read_inference
from app.llm.models import LLMCall, LLMInference
from app.messenger import inbound
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.process import registry as process_registry
from app.process.models import ProcessRun, ProcessStartJob
from app.process.native_engine import NativeProcessEngine
from app.process.values import Variable
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from core import settings
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("approved", [True, False])
async def test_chat_followup_can_release_only_its_waiting_process(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, approved,
):
    db = inference_db
    chat = attachment_context
    agent_id, user_id, room_id = chat["agent_id"], chat["user_id"], chat["room_id"]
    agent = await db.get(Agent, agent_id)
    assert agent is not None
    await grant_privileges(db, user_id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent_id)
    connection = await db.scalar(select(Connection.id).join(ServiceModel, Connection.service_id == ServiceModel.id)
                                 .where(Connection.agent_id == agent_id, ServiceModel.code == "process"))
    assert connection is not None
    await set_connection_function_state(connection, "process_prepare", "enabled", commit=False)
    await set_connection_function_state(connection, "process_start_conversation", "ask", commit=False)
    engine = NativeProcessEngine()
    monkeypatch.setitem(process_registry._engines, engine.code, engine)
    process = await workflow(agent, [Variable(name="city", type="string", nullable=False)])
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "groq"))
    if provider is None:
        provider = LLMProvider(name="Synthetic Groq", catalog_code="groq")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/openai/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-groq-key")
    provider.is_active = True
    model_name = "openai/gpt-oss-20b"
    model = LLM(code=f"process-chat-groq-{uuid4().hex}", provider=provider, llm_name=model_name, label="Synthetic Groq",
                cost_per_input_token=1, cost_per_output_token=2)
    db.add(model)
    await db.flush()
    profile = LlmProfile(label="Synthetic Process Chat", text_low_llm_id=model.id, text_low_reasoning_effort="low")
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    agent.fallback_profile_id = None
    await db.commit()
    process_code, process_id = process.code, process.id

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    signal = Signal("synthetic-process-chat")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    real_http = httpx.AsyncHTTPTransport.handle_async_request
    real_http2 = httpx2.AsyncHTTPTransport.handle_async_request

    async def external_boundary(transport, request):
        if request.url.host == "127.0.0.1" and request.url.port == unused_tcp_port:
            sender = real_http2 if isinstance(transport, httpx2.AsyncHTTPTransport) else real_http
            return await sender(transport, request)
        response_type = httpx2.Response if isinstance(transport, httpx2.AsyncHTTPTransport) else httpx.Response
        if request.url.path.endswith("/embeddings"):
            body = json.loads(request.content)
            vector = [1.0] + [0.0] * (body.get("dimensions", 1536) - 1)
            return response_type(200, json={"data": [{"embedding": vector} for _ in body["input"]]})
        assert request.method == "GET", request.url.path
        return response_type(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", external_boundary)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", external_boundary)
    first_text = "Start the registered synthetic workflow for me."
    second_text = "Use Oslo and launch the same workflow."
    purposes = []
    round_index = 0
    call_id = "collect-city"

    def function(name, arguments, item):
        return {"type": "function_call", "id": f"item-{item}", "status": "completed",
                "name": name, "call_id": item, "arguments": json.dumps(arguments)}

    def text(content):
        return {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": content, "annotations": []}]}

    async def respond(request):
        body = await request.json()
        assert request.headers["Authorization"] == "Bearer synthetic-groq-key"
        assert body["stream"] is True and body["model"] == model_name
        assert "previous_response_id" not in body and "store" not in body
        system = body.get("instructions") or body["input"][0]["content"]
        offered = {tool["name"] for tool in body["tools"]}
        current = first_text if round_index == 0 else second_text
        serialized = json.dumps(body["input"], ensure_ascii=False)
        assert current in serialized
        if "Prepare this assigned business Process's input dossier" in system:
            purposes.append("assessment")
            [name] = offered
            decision = {"action": "collect", "launch_requested": True, "single_launch": round_index == 0,
                        "question": "Which city?" if round_index == 0 else "",
                        "values": {} if round_index == 0 else {"city": "Oslo"}}
            item = function(name, decision, f"assessment-{round_index}")
        elif "Prepare a bounded launch permission" in system:
            purposes.append("launch-plan")
            assert round_index == 1 and approved
            [name] = offered
            item = function(name, {"launches": [{"workflow_id": process_code, "input": {"city": "Oslo"}}]}, "plan")
        else:
            purposes.append(f"chat-{round_index}")
            assert {"process_prepare", "process_start_conversation"} <= offered
            receipts = [entry for entry in body["input"] if entry.get("type") == "function_call_output"]
            if receipts:
                assert receipts[-1]["call_id"] == call_id
                receipt = json.loads(receipts[-1]["output"])
                if round_index == 0:
                    assert receipt["status"] == "collecting" and receipt["run_id"]
                    item = text("Which city should I use?")
                elif approved:
                    assert receipt["started"] is True
                    assert f"Successful Process launch receipts observed in this run: {receipt['run_id']}." in system
                    item = text("I started the requested workflow for Oslo.")
                else:
                    assert "run_id" not in receipt
                    item = text("The workflow was not started.")
            else:
                assert round_index == 0 or str(waiting_id) in (system + serialized)
                item = function("process_prepare" if round_index == 0 else "process_start_conversation",
                                {"workflow_id": process_code} if round_index == 0 else
                                {"workflow_id": process_code, "input": {"city": "Oslo"}}, call_id)
        terminal = {"id": f"response-{len(purposes)}", "object": "response", "model": model_name,
                    "created_at": 1, "status": "completed", "output": [item],
                    "usage": {"input_tokens": 9, "output_tokens": 2, "total_tokens": 11}}
        return web.Response(text=responses_sse(terminal, empty_terminal=True), content_type="text/event-stream")

    async def execute():
        async with get_db_session():
            round_ = await claim_next_round("synthetic-process-chat")
            assert round_ is not None and round_.lease_token is not None and round_.driver_code == "internal"
            key, lease = round_.id, round_.lease_token
        await scheduler._execute(key, lease)
        async with get_db_session() as observe:
            result = await observe.get(ConversationRound, key)
            assert result is not None
            return key, result.status, result.last_error

    async def send(value):
        response = await chat["client"].post(f"/api/chat/rooms/{room_id}/messages", headers=chat["headers"],
                                             json={"text": value, "client_message_id": str(uuid4())})
        assert response.status_code == 201, response.text

    server = web.Application()
    server.router.add_post("/openai/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(40):
            await send(first_text)
            first_round, status, error = await execute()
            assert status == "SUCCEEDED", error
            async with get_db_session() as observe:
                [waiting] = (await observe.scalars(select(ProcessRun).where(ProcessRun.process_id == process_id))).all()
                assert waiting.status == "waiting" and waiting.input == {}
                waiting_id = waiting.id
                assert await observe.scalar(select(ProcessStartJob.id).where(ProcessStartJob.run_id == waiting_id)) is None
            assert purposes == ["chat-0", "assessment", "chat-0"]

            round_index = 1
            call_id = "launch-approved-dossier"
            await send(second_text)
            second_round, status, error = await execute()
            assert status == "WAITING_APPROVAL", error
            assert second_round != first_round
            async with get_db_session() as observe:
                [action] = (await observe.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"round:{second_round}",
                ))).all()
                assert action.status == "pending" and action.capability_name == "process_start_conversation"
                assert await observe.scalar(select(ProcessStartJob.id).where(ProcessStartJob.run_id == waiting_id)) is None
                assert await answer_action(action.id, user_id=user_id, approved=approved)
            assert await wake_authorization_context(agent_id, f"round:{second_round}")
            resumed_round, status, error = await execute()
            assert resumed_round == second_round and status == "SUCCEEDED", error
    finally:
        await runner.cleanup()

    async with get_db_session() as observe:
        [retained] = (await observe.scalars(select(ProcessRun).where(ProcessRun.process_id == process_id))).all()
        assert retained.id == waiting_id
        starts = (await observe.scalars(select(ProcessStartJob.id).where(ProcessStartJob.run_id == waiting_id))).all()
        assert len(starts) == int(approved)
        if approved:
            assert retained.input["city"] == {"type": "string", "value": "Oslo"}
        else:
            assert retained.status == "waiting" and retained.input == {}
        assert await claim_next_round("synthetic-process-chat") is None
        calls = (await observe.scalars(select(LLMCall).where(
            LLMCall.conversation_round_id.in_([first_round, second_round]),
        ))).all()
        assert len(calls) == len(purposes)
        assert all(call.status == "completed" and call.cost > 0 and call.effective_model == model_name
                   and call.agent_id == agent_id for call in calls)
        expected_purposes = {LLMCallPurpose.CONVERSATION_TEXT, LLMCallPurpose.CONVERSATION_PROCESS_INPUTS}
        if approved:
            expected_purposes.add(LLMCallPurpose.CONVERSATION_PROCESS_ADMISSION)
        assert {call.purpose for call in calls} == expected_purposes
        keys = (await observe.scalars(select(LLMInference.id).where(
            LLMInference.request["conversation_round_id"].astext.in_([str(first_round), str(second_round)]),
        ))).all()
        requests = [(await read_inference(key)).request for key in keys]
        assert {request.output.contract for request in requests if getattr(request, "rust_generic_output", False)} == (
            {"galaris.conversation.process-inputs/v1", "galaris.conversation.process-launch-plan/v1"} if approved else
            {"galaris.conversation.process-inputs/v1"}
        )
    assert purposes == ["chat-0", "assessment", "chat-0", "chat-1",
                        *(["assessment", "launch-plan"] if approved else []), "chat-1"]
