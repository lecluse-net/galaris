"""Verify skill admission through the Chat, Deep and Task entry points."""

import asyncio
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import DispatchDecision, DispatchResult, executor_service, facade, registry
from app.agent.contracts import AgentRunContext, ConversationWorkAnalysis, ResolvedModel
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import controller, deep
from app.conversation import scheduler as chat_scheduler
from app.conversation.models import ConversationRound, DeepSubmission
from app.conversation.service import claim_next_round
from app.harness import conversation, rust_driver, rust_tool_turn
from app.llm import LlmProfile, legacy_protocol_decoder
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import Message, create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.services import ServiceModel, initialize_admin_agent_connections
from app.skill import skill_service
from app.task import scheduler as task_scheduler
from app.task.models import Task, TaskStatus
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("entry", "provider_code", "recovery"), [
    ("chat", "openrouter", None), ("task", "deepseek", None),
    ("deep", "deepseek", "resume"), ("deep", "openrouter", "revoked"),
])
async def test_rust_skills_load_with_current_authorization(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, entry, provider_code, recovery,
):
    chat_wire = provider_code == "deepseek"
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    db = inference_db
    agent, owner, _ = await _scope(db)
    agent.agent_driver = rust_driver.RUST_HARNESS.code
    await initialize_admin_agent_connections(agent.id)
    process = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "process",
    ))
    if process is not None:
        await set_connection_function_state(process.id, "process_start_conversation", "disabled", commit=False)
    for code in ("galaris-knowledge", "galaris-lab"):
        skill = await skill_service.get_by_code(code)
        await skill_service.set_agent_authorization(skill.id, agent.id, "enabled")
    lab_id = skill.id
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic skill provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    llm = LLM(provider=provider, code=f"rust-skills-{uuid4().hex}", label="Synthetic skill model",
              llm_name="deepseek-chat" if chat_wire else "deepseek/deepseek-chat",
              cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Rust skills", text_low_llm_id=llm.id, text_standard_llm_id=llm.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent_id, owner_id, llm_id = agent.id, owner.id, llm.id
    objective = "Consult the Lab guide and find its evaluation choices."
    room_id = task_id = None
    if entry == "task":
        task = Task(label="Synthetic skill consultation", objective=f"<p>{objective} Use task_get for the status.</p>",
                    status=TaskStatus.DISPATCH, agent=agent, requester_user_id=owner.id, data={})
        db.add(task)
        await db.flush()
        task_id = task.id
    await db.commit()
    if entry != "task":
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id

    signal = Signal("synthetic-rust-skills")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(chat_scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", conversation.HarnessConversationController().run)
    monkeypatch.setattr(conversation, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(conversation, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=llm_id, code=llm.code, model_name=llm.llm_name, label=llm.label, requested_effort="standard",
    )))
    sdk = AsyncMock(side_effect=AssertionError("Skill admission must use the Rust tool loop."))
    monkeypatch.setattr(conversation, "build_internal_skill_capabilities", sdk)
    monkeypatch.setattr(conversation, "create_agent", sdk)
    monkeypatch.setattr(rust_driver, "run_rust_task_text", sdk)
    monkeypatch.setattr(legacy_protocol_decoder, "decode_protocol", sdk)

    async def python_http(_transport, request):
        if request.method == "POST" and request.url.path.endswith("/embeddings"):
            query = json.loads(request.content)
            vector = [1.0] + [0.0] * (query.get("dimensions", 1536) - 1)
            return httpx.Response(200, json={"data": [{"embedding": vector} for _ in query["input"]]})
        assert request.method == "GET"
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    requests = []
    boundary = asyncio.Event()
    if recovery:
        relay = rust_tool_turn.relay_native_turn

        async def hold(process, request, *, inference_id, replay, **options):
            if not replay and len(requests) == 1 and not boundary.is_set():
                boundary.set()
                await asyncio.Future()
            return await relay(process, request, inference_id=inference_id, replay=replay, **options)

        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold)

    answer = "The Lab guide distinguishes model experiments from native Process campaigns."

    async def respond(request):
        body = await request.json()
        assert request.headers.get("Authorization") == "Bearer synthetic-key" and body["stream"] is True
        index = len(requests)
        requests.append(body)
        history = body["messages"] if chat_wire else body["input"]
        instructions = history[0]["content"] if chat_wire else body["instructions"]
        tools = [item["function"] if chat_wire else item for item in body.get("tools", [])]
        scopes = {tool["name"]: tool["parameters"]["properties"]["id"]["enum"]
                  for tool in tools if tool["name"] in {"load_capability", "read_skill_file"}}
        assert "### galaris-knowledge" in instructions
        if entry == "task":
            assert {item["name"] for item in tools} == {"load_capability", "read_skill_file", "task_get"}
        text = ""
        if index == 0:
            assert scopes == {"load_capability": ["galaris", "galaris-lab"], "read_skill_file": ["galaris-knowledge"]}
            assert "## Choose the evaluation family" not in instructions
            tool = ("load_capability", "load-1", json.dumps({"id": "galaris-lab"}))
        else:
            assert scopes == {"load_capability": ["galaris"], "read_skill_file": ["galaris-knowledge", "galaris-lab"]}
            assert "## Choose the evaluation family" in instructions
            receipts = [item for item in history if item.get("role") == "tool"] if chat_wire else [
                item for item in history if item.get("type") == "function_call_output"
            ]
            identity, content = ("tool_call_id", "content") if chat_wire else ("call_id", "output")
            assert receipts[0][identity] == "load-1"
            assert json.loads(receipts[0][content])["status"] == "loaded"
            if index == 1:
                tool = ("read_skill_file", "guide-2", json.dumps({
                    "id": "galaris-lab", "section": "Choose the evaluation family",
                }))
            elif index == 2:
                assert receipts[1][identity] == "guide-2"
                section = json.loads(receipts[1][content])
                assert "For model, prompt or mechanism experiments" in section
                assert "## Discover the experiment" not in section
                tool = ("task_get", "task-3", json.dumps({"task_id": f"galaris://task/{task_id}"})) if entry == "task" else None
                text = "" if tool else answer
            else:
                assert index == 3 and entry == "task" and receipts[2][identity] == "task-3"
                assert "EXEC" in receipts[2][content] and f"galaris://task/{task_id}" in receipts[2][content]
                tool, text = None, answer
        if chat_wire:
            wire = chat_completions_sse(body["model"], text=text, tool=tool)
        else:
            item = ({"type": "function_call", "status": "completed", "id": f"tool-{index}", "call_id": tool[1],
                     "name": tool[0], "arguments": tool[2]} if tool else
                    {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                     "content": [{"type": "output_text", "annotations": [], "text": text}]})
            wire = responses_sse({
                "id": f"skills-{index}", "object": "response", "model": body["model"], "created_at": 1,
                "status": "completed", "output": [item],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            })
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat_wire else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(35):
            if entry == "task":
                claim = await task_scheduler._claim_specific(task_id, priority=0)
                assert claim is not None
                await task_scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
                lineage = LLMCall.task_id == task_id
            else:
                async with get_db_session():
                    assert await native_facade.publish_internal_message(
                        user_id=owner_id, room_id=room_id, client_message_id=uuid4(),
                        text=f"@deep {objective}" if entry == "deep" else objective, release_request_transaction=True,
                    ) is not None
                if entry == "chat":
                    async with get_db_session():
                        round_ = await claim_next_round("rust-skills")
                        assert round_ is not None and round_.lease_token is not None
                        round_id, lease = round_.id, round_.lease_token
                    await chat_scheduler._execute(round_id, lease)
                    lineage = LLMCall.conversation_round_id == round_id
                else:
                    claim = await deep._claim()
                    assert claim is not None
                    submission_id = claim[0]
                    work = asyncio.create_task(deep._run(*claim))
                    if recovery:
                        paused = asyncio.create_task(boundary.wait())
                        try:
                            done, _ = await asyncio.wait({paused, work}, return_when=asyncio.FIRST_COMPLETED)
                            assert paused in done, "Deep ended before the checkpointed inference could be interrupted."
                        finally:
                            paused.cancel()
                            await asyncio.gather(paused, return_exceptions=True)
                        work.cancel()
                        await asyncio.gather(work, return_exceptions=True)
                        if recovery == "revoked":
                            async with get_db_session():
                                await skill_service.set_agent_authorization(lab_id, agent_id, "disabled")
                        resumed = await deep._claim()
                        assert resumed is not None and resumed.submission == submission_id and resumed.lease != claim.lease
                        await deep._run(*resumed)
                    else:
                        await work
                    lineage = LLMCall.deep_submission_id == submission_id

        async with get_db_session() as observer:
            ledger = list(await observer.scalars(select(LLMCall).where(lineage, LLMCall.llm_id == llm_id)))
            expected_requests = 1 if recovery == "revoked" else 4 if entry == "task" else 3
            assert len(requests) == len(ledger) == expected_requests
            assert all(call.status == "completed" for call in ledger)
            if entry == "task":
                saved = await observer.get(Task, task_id)
                assert saved is not None and saved.status == TaskStatus.SUCCESS, saved.last_error
                result = saved.get_execution_result()
                assert result is not None and result.result == answer and result.usage.tool_calls == 3
            elif entry == "chat":
                assert await observer.get(ConversationRound, round_id) is not None
                outputs = list(await observer.scalars(select(Message.text).where(
                    Message.messenger_room_id == room_id, Message.direction == "outbound",
                )))
                assert outputs == [answer]
            else:
                submission = await observer.get(DeepSubmission, submission_id)
                assert submission is not None
                assert submission.state == ("failed" if recovery == "revoked" else "completed")
                if recovery != "revoked":
                    reply = await observer.get(Message, submission.response_message_id)
                    assert reply is not None and reply.text == answer
        sdk.assert_not_called()
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
