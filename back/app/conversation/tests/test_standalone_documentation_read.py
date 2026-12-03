"""One OpenRouter Documentation read on the real autonomous Chat API."""

import asyncio
import json
from datetime import datetime, timedelta, timezone
from functools import partial
from pathlib import Path
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation.models import ConversationRound
from app.documentation import facade as documentation
from app.llm import LLM
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.provider_models import LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message
from app.services import documentation_service
from app.services.models import Service
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.params import params_service
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_dispatch import JEV
from .test_standalone_round import _standalone
from .test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter


TOOL = "documentation_catalog"
CALL = "synthetic-documentation-catalogue"
ANSWER = "The installed documentation has a catalogue at galaris://documentation/."
QUESTION = "Which catalogue lists the documentation shipped with this installation?"


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["ok", "unmounted", "revoked", "resume", "jev_direct", "jev_resume", "jev_revoked"])
async def test_openrouter_autonomous_uses_the_local_documentation_receipt(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    with_jev = outcome.startswith("jev_")
    outcome = outcome.removeprefix("jev_")
    port = unused_tcp_port_factory()
    password = "Synthetic local catalog user"
    async with get_db_session() as db:
        agent, owner, _, model, profile = await configure_openrouter(db, port)
        if with_jev:
            decision = (await db.scalars(select(LLM).where(
                LLM.llm_provider_id == model.llm_provider_id, LLM.llm_name == JEV,
            ))).one()
            profile.decision_llm_id = decision.id
            profile.decision_fallback_policy = "text_on_failure"
            agent.profile_id = None
            assert (await db.execute(text("UPDATE public.params SET value=:value WHERE name='llm_profile_id'"),
                                     {"value": str(profile.id)})).rowcount == 1
        privileges = list(await db.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        role = Role(code=f"synthetic-documentation-role-{uuid4().hex[:8]}", privileges=privileges)
        db.add(role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(password)
        await db.flush()
        db.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        connection = await db.scalar(select(Connection).join(Service).where(
            Connection.agent_id == agent.id, Service.code == "galaris"))
        assert connection is not None and connection.active
        await set_connection_function_state(connection.id, TOOL, "enabled", commit=False)
        if outcome == "unmounted":
            await set_connection_function_state(connection.id, "documentation_search", "enabled", commit=False)
        provider = await db.get(LLMProvider, model.llm_provider_id)
        assert provider is not None
        provider.max_concurrent_calls = 1
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        assert room is not None
        room_id, agent_id, owner_id, email, connection_id, model_id, provider_id = (
            room.id, agent.id, owner.id, owner.email, connection.id, model.id, model.llm_provider_id,
        )
        database = await db.scalar(text("SELECT current_database()"))
        await db.commit()
    assert database is not None
    monkeypatch.setenv("PATH", "/nonexistent")
    load_packaged = partial(documentation.load_corpus, root=Path("/opt/galaris-documentation"))
    monkeypatch.setattr(documentation, "load_corpus", load_packaged)
    async with get_db_session():
        # The fixture switches the inherited profile via SQL. The Python
        # oracle otherwise keeps the pre-switch embedding profile in its cache.
        if with_jev:
            await params_service.refresh()
        expected = await documentation_service.documentation_catalog(agent_id)
    assert expected["pages"] > 0 and expected["uri"] == "galaris://documentation/"

    began, release = asyncio.Event(), asyncio.Event()
    seen = []
    decisions = []

    async def decide(request):
        assert with_jev and request.headers["Authorization"] == f"Bearer {KEY}"
        body = await request.json()
        decisions.append(body)
        assert body["model"] == JEV and set(body["questions"]) == {"continuity", "process"}
        state = json.loads(body["state"].split("\n\n", 1)[1])
        assert state["current_message"] == QUESTION and state["short_history"] == ""
        assert state["continuity_catalog_complete"] is True and state["process_catalog_complete"] is False
        return web.json_response({
            "id": "synthetic-docs-advice", "model": JEV,
            "answers": {key: {"type": "choice", "choice": "none"} for key in body["questions"]},
            "usage": {"input_tokens": 9, "output_tokens": 2, "cost": .000009},
        })

    async def upstream(request):
        body = await request.json()
        seen.append(body)
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        assert set(body) <= {"model", "store", "stream", "temperature", "reasoning", "instructions", "input", "tools", "parallel_tool_calls"}
        assert body["model"] == MODEL and body["stream"] and not body["store"] and body["reasoning"] == {"effort":"low"}
        assert len(decisions) == int(with_jev)
        if len(seen) == 1:
            [definition] = body["tools"]
            assert definition["name"] == TOOL and definition["type"] == "function"
            assert definition["parameters"] == {"type":"object", "properties":{}, "additionalProperties":False}
            assert body["parallel_tool_calls"] is False and body["input"][-1] == {"role":"user","content":QUESTION}
            began.set()
            await release.wait()
            if outcome == "direct":
                terminal = completed("synthetic-docs-direct", ANSWER, cost=.000023)
            else:
                terminal = completed("synthetic-docs-proposal", cost=.000023)
                terminal["output"] = [{"type":"function_call", "id":"doc-call-item", "call_id":CALL,
                                       "name":TOOL, "arguments":"{}", "status":"completed"}]
        else:
            assert len(seen) == 2 and "tools" not in body and KEY not in json.dumps(body)
            assert body["input"][-2]["call_id"] == body["input"][-1]["call_id"] == CALL
            assert body["input"][-1]["type"] == "function_call_output"
            assert json.loads(body["input"][-1]["output"]) == expected
            terminal = completed("synthetic-docs-final", ANSWER, cost=.000023)
        return web.Response(content_type="text/event-stream", text=responses_sse(terminal))

    async def wait_round(predicate):
        async with asyncio.timeout(16):
            while True:
                async with committed_database.begin() as writer:
                    round_ = await writer.scalar(select(ConversationRound).where(ConversationRound.room_id == room_id))
                    if round_ is not None and predicate(round_):
                        return round_
                    if round_ is not None and round_.status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                        pytest.fail(f"Unexpected terminal status {round_.status}: {round_.last_error}")
                await asyncio.sleep(.05)

    app = web.Application()
    app.router.add_post("/api/v1/responses", upstream)
    app.router.add_post("/api/alpha/decisions", decide)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", port).start()
    blocker = None
    try:
        async with _standalone(unused_tcp_port_factory(), database, crash=outcome == "resume") as native:
            login = await native.post("/api/auth/login-json", json={"email":email,"password":password})
            assert login.status_code == 200, login.text
            headers = {"Authorization":f"Bearer {login.json()['access_token']}"}
            sent = await native.post(f"/api/chat/rooms/{room_id}/messages", headers=headers,
                                     json={"text":QUESTION,"client_message_id":str(uuid4())})
            if outcome == "unmounted":
                assert sent.status_code == 501, sent.text
                assert seen == []
                return
            assert sent.status_code == 201, sent.text
            await asyncio.wait_for(began.wait(), 12)
            if outcome == "revoked":
                async with get_db_session():
                    await set_connection_function_state(connection_id, TOOL, "disabled")
            if outcome == "resume":
                async with committed_database.begin() as writer:
                    call = LLMCall(provider_name="Synthetic blocker before the answer", started_at=datetime.now(timezone.utc))
                    writer.add(call)
                    await writer.flush()
                    blocker = call.id
                    writer.add(LLMProviderPermit(call_id=blocker, provider_id=provider_id, priority=1,
                        expires_at=datetime.now(timezone.utc) + timedelta(minutes=1)))
            release.set()
            if outcome == "resume":
                def receipt_saved(round_):
                    if not round_.encrypted_checkpoint:
                        return False
                    data = json.loads(get_encryption_service().decrypt(round_.encrypted_checkpoint))
                    if data["effect"]["state"] != "completed":
                        return False
                    assert data["effect"]["output"] == expected
                    return True
                await wait_round(receipt_saved)
                assert len(seen) == 1
            else:
                round_ = await wait_round(lambda item: item.status == ("ERROR_RESOLVED" if outcome == "revoked" else "SUCCEEDED"))

        if outcome == "resume":
            # A fresh projection would now have a different index count. The
            # new worker must send the stored result, without running it again.
            fingerprint = load_packaged().passages[0].fingerprint
            async with committed_database.begin() as writer:
                deleted = await writer.execute(text("DELETE FROM public.documentation_passages WHERE fingerprint=:fingerprint"),
                                               {"fingerprint":fingerprint})
                if not deleted.rowcount:
                    await writer.execute(text("INSERT INTO public.documentation_passages(fingerprint,title,content) "
                        "VALUES(:fingerprint,'Synthetic index state','Synthetic index state')"), {"fingerprint":fingerprint})
                await writer.execute(text("DELETE FROM public.llm_provider_permits WHERE call_id=:blocker"), {"blocker":blocker})
                await writer.execute(text("UPDATE public.conversation_rounds SET lease_expires_at=now()-interval '1 second' "
                                          "WHERE room_id=:room"), {"room":room_id})
            async with get_db_session():
                assert (await documentation_service.documentation_catalog(agent_id))["index"] != expected["index"]
            async with _standalone(unused_tcp_port_factory(), database):
                round_ = await wait_round(lambda item: item.status == "SUCCEEDED")

        async with committed_database.begin() as writer:
            calls = list(await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id)))
            outbound = list(await writer.scalars(select(Message).where(Message.messenger_room_id == room_id, Message.direction == "outbound")))
            dispatch_calls = [call for call in calls if call.purpose == "agent.dispatch"]
            physical_text = [call for call in calls if call.purpose != "agent.dispatch"]
            assert len(dispatch_calls) == len(decisions) == int(with_jev)
            assert len(physical_text) == len(seen) == (1 if outcome in {"revoked", "direct"} else 2)
            assert all(call.llm_id == model_id for call in physical_text)
            assert all(call.requester_user_id == owner_id and call.agent_id == agent_id
                       and call.provider_code == "openrouter" and call.inference_cost > 0 for call in calls)
            if outcome == "revoked":
                assert not outbound and not round_.effect_started
            else:
                assert [reply.text for reply in outbound] == [ANSWER]
                assert round_.execution_result["tools_used"] == ([] if outcome == "direct" else [TOOL])
                assert round_.encrypted_checkpoint is None
                assert round_.attempt_count == (2 if outcome == "resume" else 1)
                if with_jev:
                    result = round_.execution_result
                    assert result["usage"]["requests"] == len(calls)
                    assert result["cost"] == pytest.approx(sum(call.inference_cost for call in calls))
                    analysis = result["metadata"]["dispatch_result"]["work_analysis"]
                    assert (analysis["continuity_status"], analysis["process_status"]) == ("none", "uncertain")
    finally:
        release.set()
        await runner.cleanup()
