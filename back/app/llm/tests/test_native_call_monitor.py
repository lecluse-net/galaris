"""Exercise the monitor's real running/history/detail reads against FastAPI."""

import asyncio
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.connection import Connection
from app.conversation.models import DeepSession
from app.llm.models import LLMCall
from app.messenger.models import Room
from app.services import ServiceModel
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password


@pytest.mark.asyncio
async def test_native_call_monitor_reopens_scoped_traces_and_preserves_totals(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    password = "Synthetic call monitor credentials 100"
    day = datetime(2026, 2, 9, tzinfo=timezone.utc)
    credential = "synthetic-deep-credential-not-for-monitor"
    other_result = "Synthetic result visible only to the other manager"
    async with committed_database.begin() as writer:
        codes = ("LLM_CALL_ACCESS", "LLM_CALL_CONTROL", "AGENT_MANAGE_ALL", "LLM_API_ACCESS")
        privileges = {row.code: row for row in await writer.scalars(select(Privilege).where(Privilege.code.in_(codes)))}
        roles = [
            Role(code="synthetic-monitor-reader", privileges=[privileges["LLM_CALL_ACCESS"]]),
            Role(code="synthetic-monitor-controller", privileges=[privileges["LLM_CALL_CONTROL"]]),
            Role(code="synthetic-monitor-global", privileges=[privileges["LLM_CALL_ACCESS"], privileges["AGENT_MANAGE_ALL"]]),
            Role(code="synthetic-monitor-api-only", privileges=[privileges["LLM_API_ACCESS"]]),
        ]
        hashed = encrypt_password(password)
        users = [
            User(email=f"synthetic-monitor-{index}-{uuid4().hex}@example.com", hashed_password=hashed,
                 is_active=True, language="en")
            for index in range(len(roles))
        ]
        title = Title(label="Synthetic monitor operators", gender="X")
        writer.add_all([*users, *roles, title])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user, role in zip(users, roles)])
        owner, other = users[:2]
        agents = [
            Agent(user_id=user.id, title_id=title.id, code=f"synthetic-monitor-{index}",
                  first_name="Synthetic", last_name=f"Agent {index}", agent_driver="internal")
            for index, user in enumerate((owner, other))
        ]
        writer.add_all(agents)
        await writer.flush()
        service = await writer.scalar(select(ServiceModel).where(ServiceModel.code == "chat"))
        assert service is not None
        connection = Connection(service_id=service.id, agent_id=agents[0].id, active=True)
        task = Task(agent_id=agents[0].id, label="Synthetic monitored task", objective="Synthetic persisted objective",
                    status=TaskStatus.SUCCESS)
        writer.add_all([connection, task])
        await writer.flush()
        room = Room(connection_id=connection.id, external_id="synthetic-monitor-room", label="Synthetic monitor room",
                    conversation_type="text", kind="direct")
        writer.add(room)
        await writer.flush()
        deep = DeepSession(room_id=room.id, agent_id=agents[0].id, requester_user_id=owner.id,
                           driver_code="synthetic-driver", target={}, inference_credential=credential)
        writer.add(deep)
        await writer.flush()

        def call(
            serial: int, state: str, started: datetime, cost: float, inference_cost: float, **fields: object,
        ) -> LLMCall:
            return LLMCall(
                id=UUID(int=serial), status=state, started_at=started, created_at=started, updated_at=started,
                completed_at=None if state == "running" else started + timedelta(seconds=1),
                provider_name="Synthetic monitor model provider", provider_code="synthetic-monitor",
                requested_model="synthetic-request", effective_model="synthetic-result",
                cost=cost, inference_cost=inference_cost, **fields,
            )

        same_time = day + timedelta(hours=12)
        before = call(1, "completed", day - timedelta(microseconds=1), 8, 16, agent_id=agents[0].id)
        complete = call(2, "completed", day, 0.125, 0.25, agent_id=agents[0].id, deep_session_id=deep.id,
                        response_text="  Synthetic persisted response  ", tool_calls=[{"name":"fixture", "arguments":{}}])
        cancelled = call(4, "cancelled", same_time, 0.25, 0.5, agent_id=agents[0].id)
        failed = call(5, "error", same_time, 0.5, 1, task_id=task.id, purpose="agent.exec", error="Synthetic interruption")
        archived = call(6, "completed", same_time, 1, 2, agent_id=agents[0].id, deleted_at=same_time,
                        deep_session_id=deep.id, response_text="Synthetic archived text")
        first_live = call(7, "running", same_time, 0.0625, 0.125, agent_id=agents[0].id, deep_session_id=deep.id)
        latest = call(8, "running", same_time, 0, 0.25, agent_id=agents[0].id, deep_session_id=deep.id,
                      is_subscription=True)
        foreign = call(9, "completed", day + timedelta(hours=20), 64, 128, agent_id=agents[1].id,
                       user_id=owner.id, requester_user_id=owner.id, response_text=other_result)
        after = call(10, "completed", day + timedelta(days=1), 4, 8, agent_id=agents[0].id)
        writer.add_all([before, complete, cancelled, failed, archived, first_live, latest, foreign, after])
        await writer.flush()
        (complete_id, cancelled_id, failed_id, archived_id, first_live_id, latest_id, foreign_id) = tuple(
            str(row.id) for row in (complete, cancelled, failed, archived, first_live, latest, foreign)
        )
        emails = [user.email for user in users]
        owner_id, managed_agent, manager_role, room_id = owner.id, agents[0].id, roles[0].id, room.id
        other_id = other.id

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        async def login(address: str) -> dict[str, str]:
            native.cookies.clear()
            response = await native.post("/api/auth/login-json", json={"email": address, "password": password})
            assert response.status_code == 200, response.text
            return {"Authorization": f"Bearer {response.json()['access_token']}"}

        async def same(path: str, headers: dict[str, str], status: int = 200):
            expected = await legacy.get(path, headers=headers)
            actual = await native.get(path, headers=headers)
            assert expected.status_code == status, (path, expected.text)
            assert actual.status_code == status, (path, actual.text)
            assert actual.json() == expected.json(), (actual.text, expected.text)
            assert credential not in actual.text
            return actual.json()

        manager, controller, global_manager, api_only = [await login(email) for email in emails]
        native.cookies.clear()
        base = "/api/llm-calls"
        dates = "date_from=2026-02-09&date_to=2026-02-09"
        running = f"{base}/running?{dates}"
        history = f"{base}/history?{dates}"
        detail = f"{base}/{complete_id}"

        # Both requests must succeed for LlmActivityPanel.load, and the same
        # persisted call is reopened through the detail reader.
        legacy_opens = await asyncio.gather(*(legacy.get(url, headers=manager) for url in (running, history, detail)))
        assert [response.status_code for response in legacy_opens] == [200, 200, 200]
        opens = await asyncio.gather(*(native.get(url, headers=manager) for url in (running, history, detail)))
        assert [response.status_code for response in opens] == [200, 200, 200]
        for path in (running, history, detail):
            assert (await native.get(path)).status_code == 401
            await same(path, api_only, 403)

        live = await same(running, manager)
        assert [item["id"] for item in live] == [latest_id, first_live_id]
        assert live[0]["completed_at"] is None and live[0]["is_subscription"]
        assert [item["id"] for item in await same(f"{running}&limit=1", manager)] == [latest_id]

        page = await same(f"{history}&page_size=1", manager)
        assert [item["id"] for item in page["items"]] == [failed_id]
        assert page["items"][0]["task_label"] == "Synthetic monitored task"
        assert page["total"] == 3 and page["page"] == page["page_size"] == 1
        assert page["summary"] == {
            "running": 2, "completed": 1, "errors": 1, "total_cost": 1.9375, "total_inference_cost": 4.125,
        }
        second = await same(f"{history}&page=2&page_size=1", manager)
        assert [item["id"] for item in second["items"]] == [cancelled_id]
        assert second["summary"] == page["summary"]
        assert (await same(f"{history}&page=50&page_size=1", manager))["items"] == []
        errors = await same(f"{history}&page_size=500&errors_only=on", manager)
        assert [item["id"] for item in errors["items"]] == [failed_id]
        assert errors["total"] == 1 and errors["summary"] == page["summary"]

        deep_page = await same(f"{history}&deep_room_id={room_id}", manager)
        assert [item["id"] for item in deep_page["items"]] == [complete_id]
        assert deep_page["summary"] == {
            "running": 2, "completed": 1, "errors": 0, "total_cost": 1.1875, "total_inference_cost": 2.625,
        }
        assert deep_page["items"][0]["deep_room_id"] == str(room_id)
        assert await same(f"{running}&deep_room_id={uuid4()}", manager) == []
        assert await same(f"{history}&deep_room_id={room_id}", controller) == {
            "items": [], "total": 0, "page": 1, "page_size": 50,
            "summary": {"running": 0, "completed": 0, "errors": 0, "total_cost": 0, "total_inference_cost": 0},
        }

        reopened = await same(detail, manager)
        assert reopened == deep_page["items"][0]
        assert reopened["response_text"] == "Synthetic persisted response"
        assert "user_id" not in reopened
        assert other_result not in str(await same(history, manager))
        await same(f"{base}/{archived_id}", manager, 404)
        await same(f"{base}/{foreign_id}", manager, 404)
        await same(detail, controller, 404)
        assert (await same(f"{base}/{foreign_id}", global_manager))["response_text"] == other_result
        assert (await same(history, global_manager))["summary"]["total_cost"] == 65.9375
        assert [item["id"] for item in (await same(history, controller))["items"]] == [foreign_id]

        # Bounds and invalid values are rejected without echoing input.
        await same(f"{base}/running?limit=51", manager, 422)
        await same(f"{base}/history?page=0&page_size=501&errors_only=bad", manager, 422)
        invalid_id = "invalid-call-id"
        for client in (legacy, native):
            invalid = await client.get(f"{base}/{invalid_id}", headers=manager)
            assert invalid.status_code == 422
            error, = invalid.json()["detail"]
            assert error["loc"] == ["path", "call_id"] and error["type"] == "uuid_parsing"
            assert error["msg"].startswith("Input should be a valid UUID")
            # Rust need not repeat Pydantic's offending-character/offset hint.
            assert invalid_id not in invalid.text and "input" not in error

        assert (await same(f"{base}/{latest_id}", manager))["status"] == "running"
        async with committed_database.begin() as writer:
            await writer.execute(update(LLMCall).where(LLMCall.id == UUID(latest_id)).values(
                status="completed", completed_at=same_time + timedelta(seconds=1), response_text="Synthetic settled result",
            ))
        assert [item["id"] for item in await same(running, manager)] == [first_live_id]
        refreshed = await same(f"{history}&page_size=1", manager)
        assert [item["id"] for item in refreshed["items"]] == [latest_id]
        assert refreshed["items"][0] == await same(f"{base}/{latest_id}", manager)
        assert refreshed["items"][0]["response_text"] == "Synthetic settled result"
        assert refreshed["total"] == 4
        assert refreshed["summary"] == {**page["summary"], "running": 1, "completed": 2}

        async with committed_database.begin() as writer:
            await writer.execute(update(Agent).where(Agent.id == managed_agent).values(user_id=other_id))
        assert await same(running, manager) == []
        assert (await same(history, manager))["summary"]["total_cost"] == 0
        await same(detail, manager, 404)
        async with committed_database.begin() as writer:
            await writer.execute(delete(Assignment).where(Assignment.user_id == owner_id, Assignment.role_id == manager_role))
        await same(history, manager, 403)
