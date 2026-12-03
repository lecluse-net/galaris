"""Use the real autonomous HTTP worker with packaged Skills and Documentation."""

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
from app.skill.models import AgentSkill, Skill
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.params import params_service
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_dispatch import JEV
from .test_standalone_round import _standalone
from .test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter

DOC = "documentation_catalog"
LOAD = "load_capability"
KNOWLEDGE = "skill_galaris_knowledge_read_file"
LAB = "skill_galaris_lab_read_file"
SKILLS = ("galaris", "galaris-knowledge", "galaris-lab", "galaris-plugin-development")
QUESTION = "Open the installed Lab guide and find a reference."
ANSWER = "The installed Lab guide has a reference for Process campaigns."
RESOURCE = "references/process-campaigns.md"
COSTS = (.000021, .000022, .000023)


def function_response(slot, name, args):
    terminal = completed(f"synthetic-local-tools-{slot}", cost=COSTS[slot - 1])
    terminal["output"] = [{
        "type": "function_call", "status": "completed", "id": f"tool-item-{slot}",
        "call_id": f"tool-call-{slot}", "name": name, "arguments": json.dumps(args),
    }]
    return terminal


def tool_exchange(slot, name, args, output):
    return [
        {"type": "function_call", "status": "completed", "id": f"tool-item-{slot}",
         "call_id": f"tool-call-{slot}", "name": name, "arguments": json.dumps(args, separators=(",", ":"))},
        {"type": "function_call_output", "call_id": f"tool-call-{slot}", "output": output},
    ]


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["lab_read", "jev_resume", "revoked"])
async def test_standalone_openrouter_runs_packaged_skills_and_documentation(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    resume = outcome == "jev_resume"
    revoked = outcome == "revoked"
    second_tool = DOC if resume else LAB
    second_args = {} if resume else {"path": RESOURCE}
    provider_port = unused_tcp_port_factory()
    password = "Synthetic autonomous Chat tool set"
    async with get_db_session() as db:
        agent, owner, _, model, profile = await configure_openrouter(db, provider_port)
        if resume:
            decision = (await db.scalars(select(LLM).where(
                LLM.llm_provider_id == model.llm_provider_id, LLM.llm_name == JEV,
            ))).one()
            profile.decision_llm_id = decision.id
            profile.decision_fallback_policy = "text_on_failure"
            agent.profile_id = None
            assert (await db.execute(text("UPDATE public.params SET value=:value WHERE name='llm_profile_id'"),
                                     {"value": str(profile.id)})).rowcount == 1
        grants = list(await db.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND")))))
        assert {grant.code for grant in grants} == {"CHAT_ACCESS", "CHAT_SEND"}
        role = Role(code=f"fixture-chat-tools-{uuid4().hex[:8]}", privileges=grants)
        db.add(role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(password)
        await db.flush()
        db.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        installed = dict((await db.execute(select(Skill.code, Skill.id).where(
            Skill.code.in_(SKILLS), Skill.owner_agent_id.is_(None), Skill.system.is_(True),
            Skill.enabled.is_(True), Skill.deleted_at.is_(None),
        ))).all())
        assert set(installed) == set(SKILLS)
        for skill_id in installed.values():
            override = await db.scalar(select(AgentSkill).where(
                AgentSkill.agent_id == agent.id, AgentSkill.skill_id == skill_id,
            ))
            assert override is not None
            override.active = True
        connection = await db.scalar(select(Connection).join(Service).where(
            Connection.agent_id == agent.id, Service.code == "galaris", Connection.active,
        ))
        assert connection is not None
        await set_connection_function_state(connection.id, DOC, "enabled", commit=False)
        provider = await db.get(LLMProvider, model.llm_provider_id)
        assert provider is not None
        provider.max_concurrent_calls = 1
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id)
        assert room is not None
        room_id, agent_id, owner_id, email, model_id, provider_id = (
            room.id, agent.id, owner.id, owner.email, model.id, model.llm_provider_id,
        )
        database = await db.scalar(text("SELECT current_database()"))
        await db.commit()
    assert database is not None
    monkeypatch.setenv("PATH", "/nonexistent")
    load_packaged = partial(documentation.load_corpus, root=Path("/opt/galaris-documentation"))
    monkeypatch.setattr(documentation, "load_corpus", load_packaged)
    if resume:
        async with get_db_session():
            await params_service.refresh()
            expected_doc = await documentation_service.documentation_catalog(agent_id)
        assert expected_doc["pages"] > 0 and expected_doc["uri"] == "galaris://documentation/"
        second_output = None
    else:
        second_output = (Path("/opt/galaris/system-skills/galaris-lab") / RESOURCE).read_text(encoding="utf-8")
        assert second_output
        expected_doc = None

    entered = [asyncio.Event(), asyncio.Event()]
    release = [asyncio.Event(), asyncio.Event()]
    seen = []
    decisions = []
    load_args = {"id": "galaris-lab"}

    async def decide(request):
        body = await request.json()
        decisions.append(body)
        assert resume and len(decisions) == 1 and request.headers["Authorization"] == f"Bearer {KEY}"
        assert body["model"] == JEV and set(body["questions"]) == {"continuity", "process"}
        state = json.loads(body["state"].split("\n\n", 1)[1])
        assert state["current_message"] == QUESTION and state["short_history"] == ""
        return web.json_response({
            "id": "synthetic-tools-jev", "model": JEV,
            "answers": {key: {"type": "choice", "choice": "none"} for key in body["questions"]},
            "usage": {"input_tokens": 9, "output_tokens": 2, "cost": .000009},
        })

    async def upstream(request):
        body = await request.json()
        seen.append(body)
        slot = len(seen)
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        assert body["model"] == MODEL and body["stream"] is True and body["store"] is False
        assert body["reasoning"] == {"effort": "low"} and len(decisions) == int(resume)
        if slot <= 2:
            tools = {item["name"]: item for item in body["tools"]}
            assert set(tools) == ({DOC, LOAD, KNOWLEDGE} if slot == 1 else {DOC, LOAD, KNOWLEDGE, LAB})
            assert len(tools) == len(body["tools"]) and body["parallel_tool_calls"] is False
            assert tools[LOAD]["parameters"]["required"] == ["id"]
            assert "enum" not in tools[LOAD]["parameters"]["properties"]["id"]
            assert set(tools[KNOWLEDGE]["parameters"]["properties"]) == {"path", "section"}
            assert "Understand and explain Galaris" in tools[KNOWLEDGE]["parameters"]["properties"]["section"]["enum"]
            assert KNOWLEDGE in body["instructions"]
            if slot == 1:
                assert LAB not in body["instructions"] and body["input"][-1] == {"role": "user", "content": QUESTION}
                terminal = function_response(slot, LOAD, load_args)
            else:
                assert LAB in body["instructions"]
                assert set(tools[LAB]["parameters"]["properties"]) == {"path", "section"}
                assert RESOURCE in tools[LAB]["description"]
                assert body["input"][-2:] == tool_exchange(1, LOAD, load_args, "{}")
                terminal = function_response(slot, second_tool, second_args)
            entered[slot - 1].set()
            await release[slot - 1].wait()
        else:
            assert slot == 3 and "tools" not in body and "parallel_tool_calls" not in body
            assert KEY not in body["instructions"] and LAB in body["instructions"]
            assert body["input"][-4:-2] == tool_exchange(1, LOAD, load_args, "{}")
            output = body["input"][-1]["output"]
            assert (json.loads(output) == expected_doc if resume else output == second_output)
            assert body["input"][-2:] == tool_exchange(2, second_tool, second_args, output)
            terminal = completed("synthetic-local-tools-final", ANSWER, cost=COSTS[2])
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
    await web.TCPSite(runner, "127.0.0.1", provider_port).start()
    blocker = None
    first_physical_ids = set()
    try:
        async with _standalone(unused_tcp_port_factory(), database, crash=resume) as native:
            login = await native.post("/api/auth/login-json", json={"email": email, "password": password})
            assert login.status_code == 200, login.text
            headers = {"Authorization": f"Bearer {login.json()['access_token']}"}
            sent = await native.post(f"/api/chat/rooms/{room_id}/messages", headers=headers,
                                     json={"text": QUESTION, "client_message_id": str(uuid4())})
            assert sent.status_code == 201, sent.text
            await asyncio.wait_for(entered[0].wait(), 12)
            if revoked:
                async with committed_database.begin() as writer:
                    await writer.execute(text("UPDATE public.agent_skills SET active=false "
                                              "WHERE agent_id=:agent AND skill_id=:skill"),
                                         {"agent": agent_id, "skill": installed["galaris-lab"]})
            release[0].set()
            if not revoked:
                await asyncio.wait_for(entered[1].wait(), 12)
                if resume:
                    async with committed_database.begin() as writer:
                        call = LLMCall(provider_name="Synthetic occupied provider before final answer",
                                       started_at=datetime.now(timezone.utc))
                        writer.add(call)
                        await writer.flush()
                        blocker = call.id
                        writer.add(LLMProviderPermit(call_id=blocker, provider_id=provider_id, priority=1,
                                                     expires_at=datetime.now(timezone.utc) + timedelta(minutes=1)))
                release[1].set()
            if resume:
                def effects_committed(round_):
                    if round_.status != "RUNNING" or not round_.encrypted_checkpoint:
                        return False
                    saved = json.loads(get_encryption_service().decrypt(round_.encrypted_checkpoint))
                    if len(saved["effects"]) != 2:
                        return False
                    assert round_.effect_started
                    assert [item["request"]["name"] for item in saved["effects"]] == [LOAD, DOC]
                    assert saved["effects"][1]["result"] == expected_doc
                    return True

                before = await wait_round(effects_committed)
                async with committed_database.begin() as writer:
                    first_physical_ids = set(await writer.scalars(select(LLMCall.id).where(
                        LLMCall.conversation_round_id == before.id, LLMCall.purpose != "agent.dispatch",
                        LLMCall.status == "completed",
                    )))
                assert len(seen) == len(first_physical_ids) == 2
            else:
                result = await wait_round(lambda item: item.status == ("ERROR_RESOLVED" if revoked else "SUCCEEDED"))

        if resume:
            # Change the observable local projection after the durable read.
            # Re-executing the read would send a different index to OpenRouter.
            fingerprint = load_packaged().passages[0].fingerprint
            async with committed_database.begin() as writer:
                deleted = await writer.execute(text("DELETE FROM public.documentation_passages WHERE fingerprint=:fp"),
                                               {"fp": fingerprint})
                if not deleted.rowcount:
                    await writer.execute(text("INSERT INTO public.documentation_passages(fingerprint,title,content) "
                                              "VALUES(:fp,'Synthetic changed index','Synthetic changed index')"),
                                         {"fp": fingerprint})
                await writer.execute(text("DELETE FROM public.llm_provider_permits WHERE call_id=:blocker"),
                                     {"blocker": blocker})
                await writer.execute(text("UPDATE public.conversation_rounds SET lease_expires_at=now()-interval '1 second' "
                                          "WHERE room_id=:room"), {"room": room_id})
            async with get_db_session():
                assert (await documentation_service.documentation_catalog(agent_id))["index"] != expected_doc["index"]
            async with _standalone(unused_tcp_port_factory(), database):
                result = await wait_round(lambda item: item.status == "SUCCEEDED")

        async with committed_database.begin() as writer:
            calls = list(await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == result.id)))
            outbound = list(await writer.scalars(select(Message).where(
                Message.messenger_room_id == room_id, Message.direction == "outbound",
            )))
        physical = [call for call in calls if call.purpose != "agent.dispatch"]
        assert len(physical) == len(seen) == (1 if revoked else 3)
        assert len(calls) - len(physical) == len(decisions) == int(resume)
        assert first_physical_ids <= {call.id for call in physical}
        assert all(call.status == "completed" and call.llm_id == model_id for call in physical)
        assert all(call.requester_user_id == owner_id and call.agent_id == agent_id
                   and call.provider_code == "openrouter" for call in calls)
        assert sorted(call.inference_cost for call in physical) == pytest.approx(COSTS[:len(physical)])
        if revoked:
            assert not outbound and not result.effect_started
        else:
            assert [reply.text for reply in outbound] == [ANSWER]
            assert result.execution_result["tools_used"] == [LOAD, second_tool]
            assert result.execution_result["usage"]["requests"] == len(calls)
            assert result.execution_result["cost"] == pytest.approx(sum(call.inference_cost for call in calls))
            assert result.encrypted_checkpoint is None and result.attempt_count == (2 if resume else 1)
    finally:
        for event in release:
            event.set()
        await runner.cleanup()
