"""Use the native Chat listener, provider slots and live Agent directory account."""

import asyncio
import json
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import select, text

from app.agent.models import Agent, AgentTeam
from app.connection import Connection
from app.connection.facade import set_connection_function_state, set_management_scope
from app.conversation.models import ConversationRound
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.provider_models import LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message
from app.services.models import Service
from app.skill.models import AgentSkill, Skill
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.team import TeamModel, TeamUserModel
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .test_standalone_round import _standalone
from .test_standalone_round_openrouter import KEY, MODEL, completed, configure_openrouter
from .test_standalone_round_tool_set import COSTS, LOAD, SKILLS, function_response, tool_exchange

FIRST = "agent_list"
TEAM_LIST = "team_list"
AGENT_TEAM_LIST = "agent_team_list"
TEAM = "Synthetic copper directory team"
NAME = "Copper observer"
QUESTION = "Read the sample Agent and its teams."
ANSWER = "The sample directory contains the copper observer and team."
PASSWORD = "Synthetic directory Chat listener"


@dataclass(frozen=True)
class Fixture:
    database: str
    room: UUID
    agent: int
    owner: int
    outsider: int
    email: str
    peer: int
    team: int
    account: int
    model: int
    provider: int


async def setup_directory(port, *, admin):
    async with get_db_session() as db:
        agent, owner, outsider, model, _ = await configure_openrouter(db, port)
        codes = ("CHAT_ACCESS", "CHAT_SEND", "AGENT_EDIT", "TEAM_ACCESS") if admin else ("CHAT_ACCESS", "CHAT_SEND")
        grants = {item.code: item for item in await db.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        assert set(grants) == set(codes)
        room_role = Role(code=f"fixture-directory-room-{uuid4().hex[:8]}",
                         privileges=[grants["CHAT_ACCESS"], grants["CHAT_SEND"]])
        db.add(room_role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(PASSWORD)
        await db.flush()
        db.add(Assignment(user_id=owner.id, role_id=room_role.id, is_default=True))
        if admin:
            # The actual acting Agent's manager has the domain grants on a
            # different assignment from the selected Chat role. No mock or
            # global manager grant can substitute the AgentAdmin check.
            manager_role = Role(code=f"fixture-directory-manager-{uuid4().hex[:8]}",
                                privileges=[grants["AGENT_EDIT"], grants["TEAM_ACCESS"]])
            db.add(manager_role)
            await db.flush()
            db.add(Assignment(user_id=owner.id, role_id=manager_role.id, is_default=False))
        installed = list(await db.execute(select(Skill.code, AgentSkill).join(
            AgentSkill, AgentSkill.skill_id == Skill.id,
        ).where(
            Skill.code.in_(SKILLS), Skill.owner_agent_id.is_(None), Skill.system.is_(True),
            Skill.enabled.is_(True), Skill.deleted_at.is_(None), AgentSkill.agent_id == agent.id,
        )))
        assert {code for code, _ in installed} == set(SKILLS)
        for _, override in installed:
            override.active = True
        account = (await db.scalars(select(Connection).join(Service).where(
            Connection.agent_id == agent.id, Service.code == "agent", Connection.active,
        ))).one()
        await set_management_scope(account.id, "all" if admin else "usage", authorized=True, commit=False)
        for tool in (FIRST, AGENT_TEAM_LIST if admin else TEAM_LIST):
            await set_connection_function_state(account.id, tool, "enabled", commit=False)
        provider = await db.get(LLMProvider, model.llm_provider_id)
        assert provider is not None
        provider.max_concurrent_calls = 1
        team = TeamModel(name=TEAM, description="Synthetic bounded directory description")
        peer = Agent(user_id=owner.id, title_id=agent.title_id, code=f"fixture-peer-{uuid4().hex[:8]}",
                     first_name="Copper", last_name="observer", job_title="Synthetic reader", agent_driver="internal")
        db.add_all([team, peer])
        await db.flush()
        db.add_all([AgentTeam(agent_id=peer.id, team_id=team.id), TeamUserModel(user_id=outsider.id, team_id=team.id)])
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id, label="Synthetic directory Chat")
        assert room is not None
        database = await db.scalar(text("SELECT current_database()"))
        assert database is not None
        fixture = Fixture(database, room.id, agent.id, owner.id, outsider.id, owner.email,
                          peer.id, team.id, account.id, model.id, provider.id)
        await db.commit()
        return fixture


async def run_directory(committed_database, monkeypatch, port_factory, responses_sse, *, admin, outcome):
    provider_port = port_factory()
    fx = await setup_directory(provider_port, admin=admin)
    monkeypatch.setenv("PATH", "/nonexistent")
    second_name = AGENT_TEAM_LIST if admin else TEAM_LIST
    first_args = {"limit": 2, "team_id": fx.team, "team_name": TEAM}
    second_args = {"agent_id": fx.peer} if admin else {"search": TEAM}
    restart = not admin
    revoked = outcome == "function_revoked"
    moved = outcome == "manager_changed"
    release_second, entered_second = asyncio.Event(), asyncio.Event()
    release_final, entered_final = asyncio.Event(), asyncio.Event()
    requests = []
    first_output = None
    second_output = None

    async def upstream(request):
        nonlocal first_output, second_output
        body = await request.json()
        requests.append(body)
        slot = len(requests)
        assert request.headers["Authorization"] == f"Bearer {KEY}"
        assert body["model"] == MODEL and body["stream"] is True and body["store"] is False
        assert body["reasoning"] == {"effort": "low"}
        if slot <= 2:
            tools = {item["name"]: item["parameters"] for item in body["tools"]}
            # Skills are admitted, but no other native or foreign Service tool
            # appears and Knowledge cannot load without its Documentation right.
            assert set(tools) == {FIRST, second_name, LOAD} and len(body["tools"]) == 3
            assert body["parallel_tool_calls"] is False
            assert tools[FIRST]["properties"]["team_id"]["anyOf"][0]["exclusiveMinimum"] == 0
            assert tools[FIRST]["properties"]["limit"]["maximum"] == 500
            if admin:
                assert tools[second_name]["required"] == ["agent_id"]
            else:
                assert tools[second_name]["properties"]["search"]["maxLength"] == 200
            if slot == 1:
                assert body["input"][-1] == {"role": "user", "content": QUESTION}
                terminal = function_response(1, FIRST, first_args)
            else:
                first_output = body["input"][-1]["output"]
                parsed = json.loads(first_output)
                item, = parsed["items"]
                assert item["id"] == item["agent_id"] == fx.peer
                assert item["name"] == NAME and item["resource_uri"] == f"galaris://agent/{fx.peer}"
                assert parsed["count"] == 1 and parsed["next_offset"] is None
                assert "@example." not in first_output
                assert body["input"][-2:] == tool_exchange(1, FIRST, first_args, first_output)
                entered_second.set()
                await release_second.wait()
                terminal = function_response(2, second_name, second_args)
        else:
            assert slot == 3 and not revoked
            assert "tools" not in body and "parallel_tool_calls" not in body
            assert body["input"][-4:-2] == tool_exchange(1, FIRST, first_args, first_output)
            second_output = body["input"][-1]["output"]
            assert body["input"][-2:] == tool_exchange(2, second_name, second_args, second_output)
            parsed = json.loads(second_output)
            if admin:
                assert parsed["agent_id"] == fx.peer
                assert any(item["id"] == fx.team and item["name"] == TEAM and item["present"]
                           for item in parsed["items"])
            else:
                item, = parsed["items"]
                assert item == {"id": fx.team, "agent_id": None, "name": TEAM,
                                "description": "Synthetic bounded directory description",
                                "human_count": 1, "agent_count": 1}
            assert "@example." not in second_output
            entered_final.set()
            await release_final.wait()
            terminal = completed("synthetic-directory-final", ANSWER, cost=COSTS[2])
        return web.Response(content_type="text/event-stream", text=responses_sse(terminal))

    async def wait_round(predicate):
        async with asyncio.timeout(22):
            while True:
                async with committed_database.begin() as writer:
                    row = await writer.scalar(select(ConversationRound).where(ConversationRound.room_id == fx.room))
                    if row is not None and predicate(row):
                        return row
                    if row is not None and row.status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                        pytest.fail(f"Unexpected terminal status {row.status}: {row.last_error}")
                await asyncio.sleep(.05)

    async def open_room(native):
        login = await native.post("/api/auth/login-json", json={"email": fx.email, "password": PASSWORD})
        assert login.status_code == 200, login.text
        return {"Authorization": f"Bearer {login.json()['access_token']}"}

    app = web.Application()
    app.router.add_post("/api/v1/responses", upstream)
    runner = web.AppRunner(app, handler_cancellation=True)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", provider_port).start()
    endpoint = f"/api/chat/rooms/{fx.room}/messages"
    payload = {"text":QUESTION, "client_message_id":str(uuid4())}
    blocker = None
    before_call_ids = set()
    original_directory = None
    try:
        async with _standalone(port_factory(), fx.database, crash=restart) as native:
            sent = await native.post(endpoint, headers=await open_room(native), json=payload)
            assert sent.status_code == 201, sent.text
            await asyncio.wait_for(entered_second.wait(), 12)
            if restart:
                async with committed_database.begin() as writer:
                    call = LLMCall(provider_name="Synthetic directory capacity fence", started_at=datetime.now(timezone.utc))
                    writer.add(call)
                    await writer.flush()
                    blocker = call.id
                    writer.add(LLMProviderPermit(call_id=blocker, provider_id=fx.provider, priority=1,
                                                 expires_at=datetime.now(timezone.utc) + timedelta(minutes=2)))
            release_second.set()

            def saved_results(round_):
                if round_.status != "RUNNING" or not round_.encrypted_checkpoint:
                    return False
                saved = json.loads(get_encryption_service().decrypt(round_.encrypted_checkpoint))["effects"]
                if len(saved) != 2:
                    return False
                assert round_.effect_started
                assert [effect["request"]["name"] for effect in saved] == [FIRST, second_name]
                assert saved[0]["result"] == first_output
                if restart:
                    assert json.loads(saved[1]["result"])["items"][0]["name"] == TEAM
                else:
                    assert saved[1]["result"]["agent_id"] == fx.peer
                return True

            before = await wait_round(saved_results)
            original_directory = json.loads(get_encryption_service().decrypt(before.encrypted_checkpoint))["effects"][1]["result"]
            if restart:
                async with committed_database.begin() as writer:
                    before_call_ids = set(await writer.scalars(select(LLMCall.id).where(
                        LLMCall.conversation_round_id == before.id, LLMCall.status == "completed",
                    )))
                assert len(requests) == len(before_call_ids) == 2
            else:
                await asyncio.wait_for(entered_final.wait(), 12)
                assert json.loads(second_output) == original_directory
                if moved:
                    async with committed_database.begin() as writer:
                        target = await writer.get(Agent, fx.peer)
                        assert target is not None and target.user_id == fx.owner
                        target.user_id = fx.outsider
                release_final.set()
                result = await wait_round(lambda row: row.status == ("ERROR_RESOLVED" if moved else "SUCCEEDED"))
        if restart:
            async with get_db_session() as writer:
                team = await writer.get(TeamModel, fx.team)
                peer = await writer.get(Agent, fx.peer)
                assert team is not None and peer is not None
                team.name = "Synthetic changed directory team"
                peer.last_name = "revised"
                if revoked:
                    await set_connection_function_state(fx.account, second_name, "ask", commit=False)
                await writer.execute(text("DELETE FROM public.llm_provider_permits WHERE call_id=:blocker"),
                                     {"blocker": blocker})
                await writer.execute(text("UPDATE public.conversation_rounds SET lease_expires_at=now()-interval '1 second' "
                                          "WHERE room_id=:room"), {"room":fx.room})
                await writer.commit()
            release_final.set()
            async with _standalone(port_factory(), fx.database) as native:
                result = await wait_round(lambda row: row.status == ("ERROR_RESOLVED" if revoked else "SUCCEEDED"))
                headers = await open_room(native)
                replay = await native.post(endpoint, headers=headers, json=payload)
                assert replay.status_code == 201 and replay.json()["id"] == sent.json()["id"]
                timeline = await native.get(endpoint, headers=headers)
                assert timeline.status_code == 200
                assert [item["text"] for item in timeline.json()["items"]] == ([QUESTION] if revoked else [QUESTION, ANSWER])
            if not revoked:
                assert second_output == original_directory

        async with committed_database.begin() as writer:
            calls = list(await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == result.id)))
            messages = list(await writer.scalars(select(Message).where(
                Message.messenger_room_id == fx.room, Message.direction == "outbound",
            )))
        expected_count = 2 if revoked else 3
        assert len(requests) == len(calls) == expected_count
        assert before_call_ids <= {call.id for call in calls}
        assert all(call.status == "completed" and call.llm_id == fx.model and call.provider_code == "openrouter"
                   and call.agent_id == fx.agent and call.requester_user_id == fx.owner for call in calls)
        assert sorted(call.inference_cost for call in calls) == pytest.approx(COSTS[:expected_count])
        if revoked or moved:
            assert not messages and result.effect_started
        else:
            assert [message.text for message in messages] == [ANSWER]
            assert result.execution_result["tools_used"] == [FIRST, second_name]
            assert result.execution_result["usage"]["requests"] == 3
            assert result.encrypted_checkpoint is None and result.attempt_count == (2 if restart else 1)
    finally:
        release_second.set()
        release_final.set()
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["resumed", "function_revoked"])
async def test_standalone_directory_reads_keep_original_slots_after_restart(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    await run_directory(committed_database, monkeypatch, unused_tcp_port_factory, responses_sse,
                        admin=False, outcome=outcome)


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["allowed", "manager_changed"])
async def test_standalone_agent_team_list_uses_live_manager_scope_before_delivery(
    committed_database, monkeypatch, unused_tcp_port_factory, responses_sse, outcome,
):
    await run_directory(committed_database, monkeypatch, unused_tcp_port_factory, responses_sse,
                        admin=True, outcome=outcome)
