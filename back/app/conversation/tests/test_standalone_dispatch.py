"""Serve a real human Chat with its Decision profile and one durable Jev receipt."""

import asyncio
import json
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.conversation.models import ConversationRound, ConversationRoundMessage
from app.llm import LLM
from app.llm.models import LLMCall, LLMProviderPermit
from app.messenger import create_internal_room
from app.process.models import ProcessRun
from core.database import get_db_session
from core.socket.tests.test_socket_standalone import mounted_socket
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter

JEV = "typesafe/jev-1.13"
PASSWORD = "Synthetic ordinary Chat decision fixture 88"
FIRST = "Describe one imaginary butterfly."
FOLLOWUP = "Which part of that imaginary butterfly is silver?"
FIRST_ANSWER = "The imaginary butterfly has silver dots."
FOLLOWUP_ANSWER = "Only its dots are silver."
DECISION_COST = .0002
TEXT_COST = .000023
FALLBACK_COST = .000011


async def identity(native, email):
    native.cookies.clear()
    response = await native.post("/api/auth/login-json", json={"email": email, "password": PASSWORD})
    assert response.status_code == 200, response.text
    return {"Authorization": f"Bearer {response.json()['access_token']}"}


async def post(native, endpoint, headers, body):
    response = await native.post(endpoint, headers=headers, json=body)
    assert response.status_code == 201, response.text
    identifier = UUID(response.json()["id"])
    async with get_db_session() as db:
        round_id = await db.scalar(select(ConversationRoundMessage.round_id).where(
            ConversationRoundMessage.message_id == identifier, ConversationRoundMessage.role == "input",
        ))
    assert round_id is not None
    return identifier, round_id


async def wait_round(round_id, *, purpose=None, state=None, model_id=None):
    async with asyncio.timeout(12):
        while True:
            async with get_db_session() as db:
                row = await db.get(ConversationRound, round_id)
                assert row is not None
                if purpose is None and row.status == "SUCCEEDED":
                    return row.execution_result
                assert row.status not in {"ERROR_RESOLVED", "CANCELLED"}, row.last_error
                if purpose is not None:
                    query = select(LLMCall).where(
                        LLMCall.conversation_round_id == round_id, LLMCall.purpose == purpose,
                    )
                    if model_id is not None:
                        query = query.where(LLMCall.llm_id == model_id)
                    call = await db.scalar(query)
                    if call is not None and call.status == state:
                        return call.id
                    assert row.status != "SUCCEEDED", row.execution_result
            await asyncio.sleep(.075)


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["lost_ack", "ambiguous", "invalid_choice", "access_denied"])
async def test_real_chat_uses_jev_once_and_the_saved_analysis_drives_the_reply(
    committed_database, unused_tcp_port_factory, responses_sse, outcome,
):
    port = unused_tcp_port_factory()
    async with get_db_session() as db:
        agent, owner, outsider, text_model, profile = await configure_openrouter(db, port)
        decision_model = (await db.scalars(select(LLM).where(
            LLM.llm_provider_id == text_model.llm_provider_id, LLM.llm_name == JEV,
        ))).one()
        profile.decision_llm_id = decision_model.id
        profile.decision_fallback_policy = "text_on_failure"
        # Use the same inherited profile path as an Agent without an explicit
        # override. The test only changes the synthetic installation setting.
        agent.profile_id = None
        changed = await db.execute(text("UPDATE public.params SET value=:value WHERE name='llm_profile_id'"),
                                   {"value": str(profile.id)})
        assert changed.rowcount == 1
        for person in (owner, outsider):
            person.email = person.email.replace("@example.test", "@example.com")
            person.hashed_password = encrypt_password(PASSWORD)
            await grant_privileges(db, person.id, "CHAT_ACCESS", "CHAT_SEND")
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        assert room is not None
        room_id, owner_id, agent_id = room.id, owner.id, agent.id
        decision_id, text_id = decision_model.id, text_model.id
        email, outsider_email = owner.email, outsider.email
        await db.commit()

    calls = []
    second_arrived = asyncio.Event()
    release_decision = asyncio.Event()

    async def upstream(request):
        body = await request.json()
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        calls.append((request.path, body))
        if request.path == "/api/alpha/decisions":
            assert set(body) == {"model", "state", "questions"}
            assert body["model"] == JEV
            system, raw = body["state"].split("\n\n", 1)
            assert "Analyze this conversational turn without executing anything." in system
            state = json.loads(raw)
            assert state["continuity_catalog_complete"] is True
            assert state["process_catalog_complete"] is False
            assert state["process_catalog"] == [] and state["continuity_candidates"] == {}
            assert set(body["questions"]) == {"continuity", "process"}
            assert all(question["type"] == "choice" and set(question["criteria"]) == {"none", "uncertain"}
                       for question in body["questions"].values())
            second = FOLLOWUP in state["current_message"]
            if second:
                assert FIRST in state["short_history"] and FIRST_ANSWER in state["short_history"]
                assert FOLLOWUP not in state["short_history"]
                second_arrived.set()
                if outcome == "ambiguous":
                    await release_decision.wait()
                if outcome == "access_denied":
                    return web.json_response({"error": {"message": "Synthetic access denied"}}, status=403)
            else:
                assert FIRST in state["current_message"] and not state["short_history"]
            return web.json_response({
                "model": JEV,
                "id": "decision-second" if second else "decision-first",
                "answers": {
                    "continuity": {"type": "choice", "choice": "none"},
                    "process": {"type": "choice", "choice": (
                        "invented-process-id" if second and outcome == "invalid_choice" else "none"
                    )},
                },
                "usage": {"input_tokens": 42, "output_tokens": 3, "cost": DECISION_COST},
            })
        assert request.path == "/api/v1/responses" and body["model"] == MODEL
        if body.get("tools"):
            assert outcome == "invalid_choice"
            [tool] = body["tools"]
            assert tool["type"] == "function" and tool["name"] == "final_result" and tool["strict"] is False
            assert FOLLOWUP in json.dumps(body["input"]) and "Select exactly one criterion" in json.dumps(body["input"])
            assert body["stream"] is True and body["store"] is False
            assert body["tool_choice"] == {"type": "function", "name": "final_result"}
            assert body["parallel_tool_calls"] is False
            assert body["temperature"] == 0.0 and body["max_output_tokens"] == 256
            terminal = {
                "id": "fallback-second", "object": "response", "model": MODEL, "status": "completed",
                "output": [{
                    "id": "fallback-item", "call_id": "fallback-choice", "type": "function_call",
                    "name": "final_result", "arguments": '{"selections":{"continuity":"none","process":"none"}}',
                    "status": "completed",
                }],
                "usage": {"input_tokens": 10, "output_tokens": 2, "total_tokens": 12, "cost": FALLBACK_COST},
            }
            return web.Response(text=responses_sse(terminal), content_type="text/event-stream")
        assert body["store"] is False and "tools" not in body
        second = body["input"][-1]["content"] == FOLLOWUP
        assert body["input"][-1]["content"] in {FIRST, FOLLOWUP}
        assert "no action has been performed" in body["instructions"]
        assert "invented-process-id" not in body["instructions"] and JEV not in body["instructions"]
        answer = FOLLOWUP_ANSWER if second else FIRST_ANSWER
        return web.Response(text=responses_sse(completed(
            "text-second" if second else "text-first", answer=answer, cost=TEXT_COST,
        )), content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/{path:.*}", upstream)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    endpoint = f"/api/chat/rooms/{room_id}/messages"
    first = {"client_message_id": str(uuid4()), "text": FIRST, "language": "en"}
    followup = {"client_message_id": str(uuid4()), "text": FOLLOWUP, "language": "en"}
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        async with (
            mounted_socket("--conversation-scheduler") as (process, address),
            httpx.AsyncClient(base_url=address, timeout=7, trust_env=False) as native,
        ):
            denied = await native.post(endpoint, headers=await identity(native, outsider_email), json=first)
            assert denied.status_code == 403
            headers = await identity(native, email)
            _, first_round = await post(native, endpoint, headers, first)
            first_result = await wait_round(first_round)
            assert first_result["result"] == FIRST_ANSWER
            assert first_result["metadata"]["dispatch_result"]["decision"]["route"] == "EXEC"
            assert first_result["cost"] == pytest.approx(DECISION_COST + TEXT_COST)
            if outcome in {"lost_ack", "invalid_choice"}:
                # The Jev receipt commits separately. Block only the next
                # physical text reservation, so killing the active worker
                # cannot confuse a confirmed decision with a text reply.
                async with committed_database.begin() as writer:
                    await writer.execute(text("""
                        CREATE FUNCTION synthetic_block_text() RETURNS trigger LANGUAGE plpgsql AS $$
                        BEGIN RAISE EXCEPTION 'synthetic lost worker ACK before text reservation'; END $$;
                    """))
                    await writer.execute(text("""
                        CREATE TRIGGER synthetic_block_text BEFORE INSERT ON public.llm_calls
                        FOR EACH ROW WHEN (NEW.purpose='conversation.text') EXECUTE FUNCTION synthetic_block_text();
                    """))
            received, round_id = await post(native, endpoint, headers, followup)
            await asyncio.wait_for(second_arrived.wait(), 8)
            if outcome in {"lost_ack", "ambiguous", "invalid_choice"}:
                await wait_round(round_id, purpose="agent.dispatch",
                                 state="running" if outcome == "ambiguous" else "completed",
                                 model_id=text_id if outcome == "invalid_choice" else decision_id)
                process.kill()
                await process.wait()
            else:
                await wait_round(round_id)

        if outcome in {"lost_ack", "ambiguous", "invalid_choice"}:
            async with committed_database.begin() as writer:
                if outcome != "ambiguous":
                    await writer.execute(text("DROP TRIGGER synthetic_block_text ON public.llm_calls"))
                expired = await writer.scalar(text(
                    "UPDATE public.conversation_rounds SET lease_expires_at=clock_timestamp()-interval '1 second' "
                    "WHERE id=:id AND status IN ('CLAIMED','RUNNING') RETURNING id",
                ), {"id": round_id})
                assert expired == round_id
        release_decision.set()

        async with (
            mounted_socket("--conversation-scheduler") as (_, address),
            httpx.AsyncClient(base_url=address, timeout=7, trust_env=False) as native,
        ):
            final = await wait_round(round_id)
            headers = await identity(native, email)
            duplicate, previous = await post(native, endpoint, headers, followup)
            assert (duplicate, previous) == (received, round_id)
            history = await native.get(endpoint, headers=headers)
            assert history.status_code == 200, history.text
            assert [item["text"] for item in history.json()["items"]] == [
                FIRST, FIRST_ANSWER, FOLLOWUP, FOLLOWUP_ANSWER,
            ]
        assert [path for path, _ in calls] == (
            ["/api/alpha/decisions", "/api/v1/responses"] * 2
            + ["/api/v1/responses"] * (outcome == "invalid_choice")
        )
    finally:
        release_decision.set()
        await runner.cleanup()

    assert final["result"] == FOLLOWUP_ANSWER
    result = final["metadata"]["dispatch_result"]
    assert result["decision"]["route"] == "EXEC" and result["decision"]["effort"] == "standard"
    assert result["pipeline_policy"] == {"use_planner": False}
    analysis = result["work_analysis"]
    assert analysis["continuity"] is analysis["process"] is None
    if outcome in {"lost_ack", "invalid_choice"}:
        assert (analysis["continuity_status"], analysis["process_status"]) == ("none", "uncertain")
        assert analysis["decision_inference"]["source"] == ("text" if outcome == "invalid_choice" else "specialized")
        if outcome == "invalid_choice":
            assert analysis["decision_inference"]["fallback_reason"] == (
                "Decision response selected an unavailable option."
            )
    else:
        assert (analysis["continuity_status"], analysis["process_status"]) == ("not_evaluated", "not_evaluated")
        assert analysis["reason"] == "analysis_unavailable" and analysis["decision_inference"] is None
    expected_count = 3 if outcome == "invalid_choice" else 2
    assert final["usage"]["requests"] == expected_count
    async with get_db_session() as db:
        saved = list(await db.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_id)))
        assert len(saved) == expected_count
        decision = next(call for call in saved if call.purpose == "agent.dispatch" and call.llm_id == decision_id)
        reply = next(call for call in saved if call.purpose == "conversation.text")
        assert decision.llm_id == decision_id and reply.llm_id == text_id
        assert decision.id != reply.id and reply.id == round_id and reply.status == "completed"
        assert all(call.agent_run_id == round_id and call.task_id is None and call.agent_id == agent_id
                   and call.requester_user_id == owner_id for call in saved)
        assert decision.tool_calls == reply.tool_calls == []
        assert final["cost"] == pytest.approx(sum(call.cost for call in saved))
        assert final["usage"]["cost"] == pytest.approx(final["cost"])
        if outcome == "lost_ack":
            assert decision.status == "completed" and decision.upstream_request_id == "decision-second"
            assert decision.cost == pytest.approx(DECISION_COST)
        else:
            assert decision.status == "error"
            if outcome == "ambiguous":
                assert decision.upstream_request_id is None
            if outcome == "invalid_choice":
                fallback = next(call for call in saved if call not in (decision, reply))
                assert fallback.purpose == "agent.dispatch" and fallback.llm_id == text_id
                assert fallback.status == "completed" and fallback.cost == pytest.approx(FALLBACK_COST)
                assert fallback.inference_cost == pytest.approx(FALLBACK_COST)
        assert not await db.scalar(select(LLMProviderPermit.call_id).where(
            LLMProviderPermit.call_id.in_([call.id for call in saved]),
        ))
        assert await db.scalar(select(ProcessRun.id).where(ProcessRun.launcher_agent_id == agent_id)) is None
