"""Verify the journal fetched when a conversation activity entry opens."""

from datetime import datetime, timedelta, timezone
from uuid import uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, AgentTeam, Title
from app.connection import Connection
from app.conversation.models import ConversationRound, DeepSession
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger.models import MessengerUser, Room, RoomUser
from app.process.models import ProcessDefinition, ProcessRun
from app.services import ServiceModel
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.team import TeamModel, TeamUserModel
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_activity_call_list_preserves_live_management_and_recorded_projection(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic trace readers password 250"
    stamp = datetime(2026, 8, 24, 9, 0, tzinfo=timezone.utc)
    argument = "synthetic-other-agent-tool-argument"
    credentials = ("synthetic-provider-only-api-key", "synthetic-provider-only-management-key",
                   "synthetic-provider-only-oauth", "synthetic-deep-only-credential")
    async with committed_database.begin() as writer:
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(
            ("LLM_CALL_ACCESS", "LLM_CALL_CONTROL", "AGENT_MANAGE_ALL"),
        )))}
        reader = Role(code="synthetic-call-reader", privileges=[privileges["LLM_CALL_ACCESS"]])
        controller = Role(code="synthetic-call-controller", privileges=[privileges["LLM_CALL_CONTROL"]])
        administrator = Role(code="synthetic-call-global", privileges=[privileges["LLM_CALL_ACCESS"],
                                                                     privileges["AGENT_MANAGE_ALL"]])
        hashed = encrypt_password(password)
        manager, peer, admin, unprivileged = [
            User(email=f"synthetic-call-{kind}@example.com", hashed_password=hashed, is_active=True, language="en")
            for kind in ("manager", "peer", "admin", "unprivileged")
        ]
        title = Title(label="Synthetic call readers", gender="X")
        team = TeamModel(name="Synthetic call dialogue grants")
        provider = LLMProvider(name="Synthetic call provider", base_url="https://models.example.test",
                               api_key=credentials[0], management_api_key=credentials[1], oauth_credentials=credentials[2])
        writer.add_all([manager, peer, admin, unprivileged, reader, controller, administrator, title, team, provider])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                        for user, role in ((manager, reader), (peer, controller), (admin, administrator))])
        agents = [Agent(user_id=user.id, title_id=title.id, code=f"synthetic-call-agent-{index}",
                        first_name=f"Synthetic {index}", last_name="Assistant", agent_driver="internal")
                  for index, user in enumerate((manager, peer))]
        model = LLM(llm_provider_id=provider.id, code="synthetic-calls-model", llm_name="synthetic-model",
                    label="Synthetic configured call model")
        writer.add_all([*agents, model])
        await writer.flush()
        writer.add_all([AgentTeam(agent_id=agents[0].id, team_id=team.id), TeamUserModel(team_id=team.id, user_id=peer.id)])
        services = {row.code: row for row in await writer.scalars(select(ServiceModel).where(
            ServiceModel.code.in_(("chat", "process")),
        ))}
        chat = services["chat"]
        connections = [Connection(service_id=chat.id, agent_id=agent.id, active=True) for agent in agents]
        member = MessengerUser(service_id=chat.id, external_id=f"user:{peer.id}", display_name="Synthetic room member",
                               galaris_user_id=peer.id)
        definition = ProcessDefinition(service_id=services["process"].id, engine_process_id="synthetic-trace-process",
                                       code="synthetic-trace-process", label="Synthetic trace Process", agent_id=agents[0].id)
        task = Task(agent_id=agents[0].id, label="Synthetic linked Task", objective="  Synthetic durable objective  ",
                    status=TaskStatus.SUCCESS)
        writer.add_all([*connections, member, definition, task])
        await writer.flush()
        rooms = [Room(connection_id=connection.id, external_id=f"synthetic-call-room-{index}",
                      label=f"Synthetic call room {index}", conversation_type="text", kind="direct")
                 for index, connection in enumerate(connections)]
        process = ProcessRun(process_id=definition.id, launcher_agent_id=agents[0].id, engine_code="native",
                             correlation_id="synthetic-trace-process", callback_token="synthetic-never-used-callback",
                             status="success")
        writer.add_all([*rooms, process])
        await writer.flush()
        writer.add(RoomUser(room_id=rooms[0].id, user_id=member.id, role="owner"))
        rounds = [ConversationRound(room_id=room.id, status="SUCCEEDED", delivery_state="DELIVERED") for room in rooms]
        deep = DeepSession(room_id=rooms[0].id, agent_id=agents[0].id, requester_user_id=manager.id,
                           driver_code="synthetic-driver", target={}, inference_credential=credentials[3])
        writer.add_all([*rounds, deep])
        await writer.flush()

        def call(offset: int, **fields: object) -> LLMCall:
            time = stamp + timedelta(seconds=offset, microseconds=offset)
            return LLMCall(started_at=time, created_at=time, updated_at=time, completed_at=time,
                           llm_id=model.id, provider_name="Synthetic recorded provider", provider_code="synthetic-test",
                           requested_model="synthetic-requested", effective_model="synthetic-effective",
                           status="succeeded", **fields)

        run = uuid4()
        oldest = call(0, conversation_round_id=rounds[0].id, agent_run_id=run,
                      requester_user_id=peer.id, user_id=peer.id, purpose="agent.exec",
                      response_text="  Synthetic round output  ", reasoning="  Synthetic thought  ",
                      request_messages=[{"role":"user", "content":[{"type":"input_image", "source":"synthetic"}]}],
                      api_token_label="Synthetic token label", raw_response='{"result":"synthetic"}',
                      tool_calls=[
                          {"name":"tool_call", "arguments":'{"name":"mcp__galaris__mcp__galaris__fixture_search","arguments":{"q":"toy"}}',
                           "result":[{"text":"  Done "}, {"text":" "}]},
                          {"name":"discard_empty", "arguments":{}, "result":None},
                          {"name":"waiting", "arguments":{}},
                      ])
        newest = call(1, conversation_round_id=rounds[0].id, purpose="conversation.text",
                      deep_session_id=deep.id, is_subscription=True, inference_cost=0.125)
        hidden = call(2, conversation_round_id=rounds[1].id, requester_user_id=manager.id, user_id=manager.id,
                      tool_calls=[{"name":"hidden", "arguments":{"secret":argument}}], purpose="conversation.text")
        archived = call(3, conversation_round_id=rounds[0].id, deleted_at=stamp, purpose="conversation.text")
        task_trace = call(4, task_id=task.id, purpose="agent.exec", prompt="Synthetic runtime reminder")
        expired = call(5, task_id=task.id, purpose="agent.exec", prompt="Synthetic archived excerpt",
                       usage={"trace_retention":"expired"}, tool_calls=[{"name":"fixture_summary"}])
        process_trace = call(6, task_id=task.id, process_run_id=process.id, purpose="process.exec")
        writer.add_all([oldest, newest, hidden, archived, task_trace, expired, process_trace])
        await writer.flush()
        round_id, hidden_round = (row.id for row in rounds)
        room_id, task_id, process_id, llm_id = rooms[0].id, task.id, process.id, model.id
        durable_objective = (task.objective or "").strip()
        assert "Synthetic durable objective" in durable_objective
        first_id, last_id, hidden_id, task_call_id, expired_id, process_call_id = map(
            str, (oldest.id, newest.id, hidden.id, task_trace.id, expired.id, process_trace.id),
        )
        emails = [user.email for user in (manager, peer, admin, unprivileged)]
        manager_id, reader_role = manager.id, reader.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            signed = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert signed.status_code == 200, signed.text
            return {"Authorization": f"Bearer {signed.json()['access_token']}"}

        async def same(path: str, headers: dict[str, str], status: int = 200):
            oracle = await legacy.get(path, headers=headers)
            assert oracle.status_code == status, oracle.text
            actual = await native.get(path, headers=headers)
            assert actual.status_code == status, (path, actual.text)
            assert actual.json() == oracle.json(), (actual.text, oracle.text)
            assert not any(value in actual.text for value in credentials)
            return actual.json()

        owner, other, global_manager, no_role = [await login(email) for email in emails]
        endpoint = "/api/llm-calls"
        activity = f"{endpoint}?conversation_round_id={round_id}&limit=500"
        native.cookies.clear()
        assert (await native.get(activity)).status_code == 401
        await same(activity, no_role, 403)
        result = await same(activity, owner)
        assert [row["id"] for row in result] == [first_id, last_id]
        assert [row["purpose"] for row in result] == ["conversation.text", "conversation.text"]
        first, last = result
        assert first["call_type"] == "vision" and first["llm_id"] == llm_id
        assert first["tool_calls"] == [
            {"name":"fixture_search", "arguments":{"q":"toy"}, "result":"Done"},
            {"name":"waiting", "arguments":{}},
        ]
        assert first["provider_name"] == "Synthetic recorded provider"
        assert first["api_token_label"] == "Synthetic token label" and first["response_text"] == "Synthetic round output"
        assert last["is_subscription"] and last["cost"] == 0 and last["inference_cost"] == 0.125
        assert [row["id"] for row in await same(f"{activity}&limit=1", owner)] == [last_id]
        assert [row["id"] for row in await same(f"{activity}&agent_run_ids={uuid4()}&agent_run_ids={run}", owner)] == [first_id]
        assert [row["id"] for row in await same(f"{activity}&deep_room_id={room_id}", owner)] == [last_id]
        assert await same(activity, other) == []  # Room ownership and team dialogue are not management.
        assert await same(f"{endpoint}?conversation_round_id={hidden_round}", owner) == []
        assert (await same(f"{endpoint}?conversation_round_id={hidden_round}", other))[0]["id"] == hidden_id
        assert (await same(f"{endpoint}?conversation_round_id={hidden_round}", global_manager))[0]["tool_calls"][0]["arguments"] == {
            "secret": argument,
        }
        task_calls = await same(f"{endpoint}?task_ids={task_id}&task_ids={uuid4()}", owner)
        assert [row["id"] for row in task_calls] == [task_call_id, expired_id]
        assert [row["prompt"] for row in task_calls] == [durable_objective, "Synthetic archived excerpt"]
        assert task_calls[1]["tool_calls"] == [{"name":"fixture_summary", "arguments":{}}]
        assert await same(f"{endpoint}?task_id={task_id}&process_run_id={process_id}", owner) == []
        linked = await same(f"{endpoint}?process_run_id={process_id}", owner)
        assert linked[0]["id"] == process_call_id and linked[0]["process_label"] == "Synthetic trace Process"
        assert await same(f"{endpoint}?conversation_round_id={uuid4()}", owner) == []
        await same(f"{activity}&limit=0", owner, 422)
        invalid = await native.get(f"{endpoint}?conversation_round_id={argument}", headers=owner)
        assert invalid.status_code == 422 and argument not in invalid.text
        assert invalid.json()["detail"][0]["loc"] == ["query", "conversation_round_id"]

        async with committed_database.begin() as writer:
            await writer.execute(update(Room).where(Room.id == room_id).values(deleted_at=stamp))
        assert await same(activity, owner) == []
        assert await same(activity, global_manager) == result
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.user_id == manager_id, Assignment.role_id == reader_role))
        await same(activity, owner, 403)
