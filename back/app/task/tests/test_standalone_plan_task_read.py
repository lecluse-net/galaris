"""One authorized local Task read by the standalone PLAN worker."""

import asyncio
import json
from uuid import UUID, uuid4

import pytest
from aiohttp import web
from sqlalchemy import delete, select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.connection import facade as connections
from app.connection.models import Connection
from app.llm.models import LLMCall
from app.services.authorization_models import ActionAuthorization
from app.services.mandatory_services import sync_integrated_service_connections
from app.services.models import Service
from app.task.models import Task, TaskStatus
from app.task.tests.test_standalone_plan import ledger, scheduler, settled, submit
from app.task.tests.test_standalone_task_worker import configure_agent, event
from core.authorize import Privilege, RolePrivilege
from core.database import get_db_session
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", [
    "lost-read-ack", "foreign-task", "ask-is-not-enabled", "scope-drift-after-read",
    "missing-task-access", "forged-literal-grant",
])
async def test_standalone_plan_reads_one_owned_task_without_replaying(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
    monkeypatch: pytest.MonkeyPatch, journey: str,
) -> None:
    monkeypatch.setenv("APP_ENV", "test")
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with get_db_session() as db:
        await sync_integrated_service_connections(agent.agent)
        connection = (await db.scalars(select(Connection).join(Service).where(
            Connection.agent_id == agent.agent, Connection.active.is_(True), Service.code == "task",
        ))).one()
        await connections.set_connection_function_state(connection.id, "task_get",
            "ask" if journey == "ask-is-not-enabled" else "enabled")
        await db.commit()
    title = "Synthetic park walk already recorded"
    renamed = "Synthetic changed title after read"
    answer = "The previously recorded park walk finished."
    final_answer = "The park walk is complete."
    async with _standalone(settings.POSTGRES_DB) as http:
        created = await http.post("/api/tasks", headers=agent.headers, json={
            "label": title, "agent_id": agent.agent, "ai": False, "objective": "<p>Local prior Task.</p>",
        })
        assert created.status_code == 201, created.text
        target = UUID(created.json()["id"])
        root = await submit(http, agent, f"Read the current status of galaris://task/{target} and report it.")
    foreign_id: int | None = None
    async with committed_database.begin() as db:
        prior = await db.get(Task, target)
        demand = await db.get(Task, root)
        assert prior and demand and prior.requester_user_id == demand.requester_user_id == agent.owner
        assert prior.agent_id == demand.agent_id == agent.agent
        grant = {"target": f"galaris://task/{target}", "capability": "*", "requirement_key": "demand",
                 "source_reference": f"galaris://task/{root}"}
        scope = demand.data["execution_scope"]
        assert scope["grants"] == [grant]
        prior.status = TaskStatus.SUCCESS
        if journey in {"foreign-task", "scope-drift-after-read"}:
            foreign = User(email=f"plan-read-outsider-{uuid4().hex}@example.test", hashed_password="unused",
                           language="en", is_active=True)
            db.add(foreign)
            await db.flush()
            foreign_id = foreign.id
            if journey == "foreign-task":
                prior.requester_user_id = foreign_id
        if journey == "forged-literal-grant":
            demand.data = {**demand.data, "execution_scope": {
                **scope, "grants": [{**grant, "target": f"galaris://task/{uuid4()}"}],
            }}
        if journey == "missing-task-access":
            await db.execute(delete(RolePrivilege).where(RolePrivilege.role_id == agent.role,
                RolePrivilege.privilege_id.in_(select(Privilege.id).where(Privilege.code == "TASK_ACCESS"))))

    seen: list[str] = []
    reached, release = asyncio.Event(), asyncio.Event()

    async def responses(request: web.Request) -> web.Response:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        assert body["stream"] is True and "tools" not in body and body["store"] is False
        prompt = body["input"][-1]["content"]
        index = len(seen)
        seen.append(prompt)
        if index == 0:
            assert f"galaris://task/{target}" in prompt and title not in prompt
            reply = json.dumps({"steps": [{"label": "Check Task status", "tools": ["task_get"],
                "objective": "Report the current state of the selected Task."}]})
        elif index == 1:
            assert f"galaris://task/{target}" in prompt and title in prompt and "SUCCESS" in prompt
            reached.set()
            await release.wait()
            reply = answer
        else:
            assert index == 2 and answer in prompt and renamed not in prompt
            reply = final_answer
        return web.Response(body=event({"type": "response.output_text.delta", "output_index": 0, "delta": reply}) + event({
            "type": "response.completed",
            "response": {"id": f"resp_plan_task_read_{index}", "status": "completed", "output": [],
                         "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12}},
        }), content_type="text/event-stream")

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with scheduler() as (worker, _http):
            if journey in {"foreign-task", "ask-is-not-enabled", "missing-task-access", "forged-literal-grant"}:
                await asyncio.sleep(.8)
                async with committed_database() as db:
                    pending = await db.get(Task, root)
                    assert pending and pending.status is TaskStatus.CREATE and pending.attempt_count == 0
                    assert await db.scalar(select(Task.id).where(Task.parent_id == root)) is None
                    assert await db.scalar(select(LLMCall.id).where(LLMCall.agent_id == agent.agent)) is None
                    assert await db.scalar(select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent.agent)) is None
                assert not seen
                return
            try:
                await asyncio.wait_for(reached.wait(), 8)
            except TimeoutError:
                async with committed_database() as db:
                    waiting = await db.get(Task, root)
                    assert waiting
                    raise AssertionError(f"PLAN never reached Task read. Root {waiting.status}, calls {len(seen)}.") from None
            async with committed_database.begin() as db:
                child = (await db.scalars(select(Task).where(Task.parent_id == root))).one()
                child_id = child.id
                await db.execute(text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": root})
                release.set()
                saved = await ledger(committed_database, child_id, True, "agent.exec")
                worker.kill()
                await worker.wait()
            async with committed_database.begin() as db:
                child = await db.get(Task, child_id)
                assert child and child.execution_result is None and child.lease_token is not None
                await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second'"
                                      " WHERE id=:id"), {"id": child_id})
                prior = await db.get(Task, target)
                assert prior and prior.label == title and prior.status is TaskStatus.SUCCESS
                prior.label = renamed
                if journey == "scope-drift-after-read":
                    assert foreign_id is not None
                    prior.requester_user_id = foreign_id
        async with scheduler() as (_worker, http):
            denied = journey == "scope-drift-after-read"
            status = TaskStatus.ERROR if denied else TaskStatus.SUCCESS
            published = await settled(committed_database, root, status)
            response = await http.get(f"/api/tasks/{root}", headers=agent.headers)
            assert response.status_code == 200 and response.json()["status"] == status.value
            async with committed_database() as db:
                journal = (await db.scalars(select(LLMCall).where(LLMCall.agent_id == agent.agent)
                            .order_by(LLMCall.started_at))).all()
                assert len(seen) == len(journal) == (2 if denied else 3)
                assert [call.purpose for call in journal] == (["agent.plan", "agent.exec"] if denied else
                    ["agent.plan", "agent.exec", "agent.plan.synthesis"])
                assert all(call.status == "completed" for call in journal)
                assert (journal[1].id, journal[1].task_attempt_id) == (saved.id, saved.task_attempt_id)
                assert journal[1].prompt and title in journal[1].prompt and renamed not in journal[1].prompt
                assert published.cost == pytest.approx(sum(call.cost for call in journal))
                child = await db.get(Task, child_id)
                assert child and child.execution_result and published.execution_result
                if denied:
                    assert child.status is TaskStatus.ERROR and child.execution_result["tools_used"] == []
                    assert answer not in child.execution_result["result"]
                    assert answer not in published.execution_result["result"]
                else:
                    assert child.execution_result["tools_used"] == ["task_get"]
                    assert child.execution_result["result"] == answer
                    assert published.execution_result["result"] == final_answer
                    assert published.execution_result["tools_used"] == ["task_get"]
                prior = await db.get(Task, target)
                assert prior and prior.label == renamed and prior.status is TaskStatus.SUCCESS
                assert await db.scalar(select(ActionAuthorization.id).where(ActionAuthorization.agent_id == agent.agent)) is None
    finally:
        release.set()
        await runner.cleanup()
