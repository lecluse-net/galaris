"""Exercise round-owned actions across the real SDK, MCP and approval boundaries."""

import asyncio
import json
import socket
from contextlib import asynccontextmanager
from uuid import uuid4

import pytest
import uvicorn
from sqlalchemy import select

from app.agent import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.conversation import ConversationRound, ConversationRoundAttempt, ConversationRoundMessage
from app.conversation import controller as round_controller, scheduler as round_scheduler
from app.conversation.service import claim_next_round
from app.harness import claude_driver
from app.harness.conversation import HarnessConversationController
from app.llm.models import LLMCall, LLMCallEvent
from app.llm.profile_models import LlmProfile
from app.messenger import Message
from core.database import get_db_session
from core.params import runtime_settings
from main import app
from tests.test_inference_lifecycle import runtime  # noqa: F401 - shared provider fixture


@asynccontextmanager
async def _http_server(application, *, lifespan="off"):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        server = uvicorn.Server(uvicorn.Config(application, lifespan=lifespan, log_level="warning", access_log=False))
        origin = f"http://127.0.0.1:{listener.getsockname()[1]}"
        worker = asyncio.create_task(server.serve(sockets=[listener]))
        try:
            async with asyncio.timeout(10):
                while not server.started:
                    await asyncio.sleep(0.01)
            yield origin
        finally:
            server.should_exit = True
            await worker


@asynccontextmanager
async def _gateway(monkeypatch):
    async with _http_server(app) as origin:
        monkeypatch.setattr(claude_driver, "CLAUDE_GATEWAY", f"{origin}/api/llm/anthropic")
        yield


@pytest.mark.asyncio
@pytest.mark.parametrize(("driver", "trigger", "call_status", "round_status"), [
    pytest.param("internal", "pause", "cancelled", "PAUSED", id="pydantic-pause"),
    pytest.param("internal", "provider", "error", "FROZEN", id="pydantic-provider-cut"),
])
async def test_interrupted_provider_stream_does_not_complete_the_round(
    attachment_context, runtime, monkeypatch, tmp_path, driver, trigger, call_status, round_status,
):
    db, model, _, mode = runtime
    context = attachment_context
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    profile = LlmProfile(label="Synthetic streaming profile", text_low_llm_id=model.id, text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = driver
    await db.commit()
    monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 1)
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    monkeypatch.setattr(round_controller, "_controller", HarnessConversationController())
    gate, receipts, closed = asyncio.Event(), [], set()
    mode.update(concurrent=True, partial_gate=gate, chat_response_ids=receipts, closed_streams=closed,
                error_after_partial=trigger == "provider")

    async with _gateway(monkeypatch), asyncio.timeout(30):
        path = f"/api/chat/rooms/{context['room_id']}"
        sent = await context["client"].post(f"{path}/messages", headers=context["headers"],
            json={"text": "Give a short greeting in French.", "language": "en", "client_message_id": str(uuid4())})
        assert sent.status_code == 201, sent.text
        round_ = await claim_next_round("embedded-interruption-test")
        assert round_ is not None and round_.lease_token is not None and round_.room_id == context["room_id"]
        assert round_.driver_code == driver
        round_.response_only = True
        round_id, lease = round_.id, round_.lease_token
        await db.commit()
        worker = asyncio.create_task(round_scheduler._execute_action(round_id, lease))
        try:
            partial = select(LLMCallEvent.id).join(LLMCall).where(
                LLMCall.conversation_round_id == round_id,
                LLMCallEvent.payload["message"]["type"].astext == "text",
            ).limit(1)
            while True:
                if worker.done():
                    await worker
                    pytest.fail("The round ended before a text fragment could be interrupted.")
                async with get_db_session() as reader:
                    if await reader.scalar(partial) is not None:
                        break
                await asyncio.sleep(0.025)
            if trigger == "pause":
                paused = await context["client"].post(f"{path}/activity/{round_id}/control", headers=context["headers"],
                                                     json={"action": "pause", "expected_attempt": 1})
                assert paused.status_code == 200, paused.text
            else:
                gate.set()
            await worker
            async with asyncio.timeout(5):
                while True:
                    async with get_db_session() as reader:
                        call = await reader.scalar(select(LLMCall).where(LLMCall.conversation_round_id == round_id))
                    if call is not None and call.status == call_status and closed:
                        break
                    await asyncio.sleep(0.025)
            async with get_db_session() as reader:
                round_ = await reader.get(ConversationRound, round_id)
                attempt = await reader.scalar(select(ConversationRoundAttempt).where(ConversationRoundAttempt.round_id == round_id))
                output = await reader.scalar(select(ConversationRoundMessage.message_id).where(
                    ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output",
                ).limit(1))
                assert round_ is not None and round_.status == round_status and output is None
                assert attempt is not None and attempt.status == ("ERROR" if trigger == "provider" else "USER_PAUSED")
            assert call.agent_run_id == round_id and call.completed_at is not None
            assert len(receipts) == 1 and closed == set(receipts)
        finally:
            gate.set()
            if not worker.done():
                worker.cancel()
                await asyncio.gather(worker, return_exceptions=True)


@pytest.mark.asyncio
@pytest.mark.parametrize("driver", ["internal"])
@pytest.mark.parametrize("pause_first", [False, True], ids=["active", "paused"])
async def test_reply_now_preserves_the_round_but_disables_tools(
    attachment_context, runtime, monkeypatch, tmp_path, driver, pause_first,
):
    from app.services import sync_integrated_service_connections

    db, model, requests, mode = runtime
    context = attachment_context
    agent = await db.get(Agent, context["agent_id"])
    assert agent is not None
    await sync_integrated_service_connections(agent.id)
    profile = LlmProfile(label="Synthetic reply profile", text_low_llm_id=model.id, text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.agent_driver, agent.profile_id = driver, profile.id
    await db.commit()
    monkeypatch.setattr(claude_driver, "CLAUDE_WORKSPACE_ROOT", tmp_path)
    monkeypatch.setattr(round_controller, "_controller", HarnessConversationController())
    gate, receipts, closed = asyncio.Event(), [], set()
    draft, reply = "Unfinished synthetic draft.", "Synthetic immediate answer."
    mode.update(concurrent=True, partial_gate=gate, chat_response_ids=receipts, closed_streams=closed, outputs=[draft, reply])
    text = "Summarize the synthetic monthly inventory."
    client, headers = context["client"], context["headers"]
    path = f"/api/chat/rooms/{context['room_id']}"

    async with _gateway(monkeypatch), asyncio.timeout(35):
        sent = await client.post(f"{path}/messages", headers=headers, json={
            "text": text, "language": "en", "client_message_id": str(uuid4()),
        })
        assert sent.status_code == 201, sent.text
        round_ = await claim_next_round("reply-now-first-attempt")
        assert round_ is not None and round_.room_id == context["room_id"] and round_.lease_token is not None
        round_id, lease = round_.id, round_.lease_token
        await db.commit()
        worker = asyncio.create_task(round_scheduler._execute_action(round_id, lease))
        try:
            partial = select(LLMCallEvent.id).join(LLMCall).where(
                LLMCall.conversation_round_id == round_id,
                LLMCallEvent.payload["message"]["type"].astext == "text",
            ).limit(1)
            while not worker.done():
                async with get_db_session() as reader:
                    if await reader.scalar(partial) is not None:
                        break
                await asyncio.sleep(0.025)
            else:
                await worker
                pytest.fail("The first provider stream ended before Reply now.")

            if pause_first:
                paused = await client.post(f"{path}/activity/{round_id}/control", headers=headers,
                                           json={"action": "pause", "expected_attempt": 1})
                assert paused.status_code == 200, paused.text
                await worker
            forced = await client.post(f"{path}/activity/{round_id}/control", headers=headers,
                                       json={"action": "respond", "expected_attempt": 1})
            assert forced.status_code == 200, forced.text
            await worker
            async with asyncio.timeout(5):
                while not closed:
                    await asyncio.sleep(0.025)
            assert closed == set(receipts) and len(receipts) == 1

            mode.pop("partial_gate")
            await db.rollback()
            resumed = await claim_next_round("reply-now-second-attempt")
            assert resumed is not None and resumed.id == round_id and resumed.lease_token is not None
            assert resumed.response_only and resumed.lease_token != lease
            resumed_lease = resumed.lease_token
            await db.commit()
            await round_scheduler._execute_action(round_id, resumed_lease)
        finally:
            gate.set()
            if not worker.done():
                worker.cancel()
                await asyncio.gather(worker, return_exceptions=True)

    detail = await client.get(f"/api/conversations/rounds/{round_id}", headers=headers)
    assert detail.status_code == 200, detail.text
    projection = detail.json()
    assert projection["status"] == "SUCCEEDED" and projection["response_text"] == reply
    assert projection["execution_result"]["metadata"]["driver_code"] == driver
    first_wire, forced_wire = requests
    assert first_wire.get("tools") and not forced_wire.get("tools")
    assert text in json.dumps(forced_wire["messages"])
    async with get_db_session() as reader:
        calls = (await reader.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id)
                                      .order_by(LLMCall.started_at))).all()
        attempts = (await reader.scalars(select(ConversationRoundAttempt).where(ConversationRoundAttempt.round_id == round_id)
                                         .order_by(ConversationRoundAttempt.attempt_number))).all()
        assert [call.status for call in calls] == ["cancelled", "completed"]
        assert [call.upstream_request_id for call in calls] == receipts
        assert {call.agent_run_id for call in calls} == {round_id}
        assert [attempt.status for attempt in attempts] == ["USER_PAUSED", "SUCCESS"]
        outputs = (await reader.scalars(select(Message.text).join(ConversationRoundMessage)
                                        .where(ConversationRoundMessage.round_id == round_id,
                                               ConversationRoundMessage.role == "output"))).all()
        assert outputs == [reply]
