"""Reopen an actual native Task only when the old slot was never submitted."""

import asyncio
from contextlib import aclosing
from copy import deepcopy
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select, text, update
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession, async_sessionmaker

from app.llm.models import LLMCall
from app.llm.provider_models import LLMProvider
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import arrived, provider, scheduler, submit
from app.task.tests.test_standalone_task_worker import configure_agent, expect, launch
from core.authorize import Assignment
from core.database import middleware as database_middleware, postgres_notification_stream
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import create_access_token
from core.user.models import User
from core.util import get_encryption_service
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_retry_reopens_proved_unsubmitted_task_once_without_replacing_its_receipt(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, unused_tcp_port: int,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with committed_database.begin() as writer:
        await writer.execute(update(LLMProvider).where(LLMProvider.id == agent.provider)
                             .values(api_key="synthetic-invalid-encrypted-key"))
        other = User(email="native-retry-other-manager@example.com", hashed_password="unused", is_active=True, language="en")
        writer.add(other)
        await writer.flush()
        await grant_privileges(writer, other.id, "TASK_EDIT")
        other_role = await writer.scalar(select(Assignment.role_id).where(Assignment.user_id == other.id))
        stranger = create_access_token({"sub":other.email, "user_id":other.id, "auth_version":other.auth_version,
                                        "role_id":other_role})
        await grant_privileges(writer, agent.owner, "TASK_ACCESS")
        own = await writer.get(User, agent.owner)
        assert own is not None
        read_role = await writer.scalar(select(Assignment.role_id).where(
            Assignment.user_id == own.id, Assignment.role_id != agent.role,
        ))
        assert read_role is not None
        read_only = create_access_token({"sub":own.email, "user_id":own.id, "auth_version":own.auth_version,
                                         "role_id":read_role})
    async with _standalone(settings.POSTGRES_DB) as http:
        subject = await submit(http, agent, "Synthetic safely retriable objective.")
        forged = await submit(http, agent, "Synthetic task with a forged old run.")
        await expect(await launch(subject), "failed", 1)
        await expect(await launch(forged), "failed", 1)
        path = f"/api/tasks/{subject}/retry"
        async with committed_database() as reader:
            root = await reader.get(Task, subject)
            assert root is not None and root.status == TaskStatus.ERROR and root.attempt_count == 1
            assert root.lease_token is None and root.execution_result["usage"] == {}
            old = (await reader.scalars(select(TaskAttempt).where(TaskAttempt.task_id == subject))).one()
            old_lease, old_receipt, old_end, old_error = old.lease_token, deepcopy(old.data), old.finished_at, old.error
            old_id, revision = old.id, root.revision
            assert old.status == "ERROR" and old_end is not None
            assert await reader.scalar(select(LLMCall.id).where(LLMCall.task_id == subject)) is None
        body = {"expected_revision":revision}
        assert (await http.post(path, json=body)).status_code == 401
        unavailable = await http.post(path, headers=agent.headers, json=body)
        assert unavailable.status_code == 503, unavailable.text

    async with committed_database.begin() as writer:
        tampered = await writer.get(Task, forged)
        assert tampered is not None and tampered.data is not None
        false_run = uuid4()
        tampered.data = {**tampered.data, "_agent_run_identity":{
            **tampered.data["_agent_run_identity"], "request_run_id":str(false_run),
        }}
        await writer.flush()
        tampered_revision = tampered.revision
        await writer.execute(update(LLMProvider).where(LLMProvider.id == agent.provider).values(
            api_key=get_encryption_service().encrypt("synthetic-standalone-key"),
        ))

    engine = committed_database.kw["bind"]
    assert isinstance(engine, AsyncEngine)
    source = postgres_notification_stream(engine.url, "galaris_task_control")
    assert source is not None
    async with (
        provider(unused_tcp_port) as wire,
        scheduler() as (_, http),
        aclosing(source) as notifications,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        try:
            assert await asyncio.wait_for(anext(notifications), 6) is None
            for headers, request, status in (
                ({"Authorization":f"Bearer {read_only}"}, body, 403),
                ({"Authorization":f"Bearer {stranger}"}, body, 404),
                (agent.headers, {"expected_revision":revision + 1}, 409),
                (agent.headers, {"expected_revision":10**20}, 409),
                (agent.headers, {"expected_revision":revision, "extra":"synthetic-not-an-argument"}, 422),
            ):
                oracle = await legacy.post(path, headers=headers, json=request)
                response = await http.post(path, headers=headers, json=request)
                assert response.status_code == oracle.status_code == status, (response.text, oracle.text)
                assert response.json() == oracle.json(), (response.text, oracle.text)
            invalid = await http.post(f"/api/tasks/{forged}/retry", headers=agent.headers,
                                      json={"expected_revision":tampered_revision})
            assert invalid.status_code == 501, invalid.text
            async with committed_database.begin() as writer:
                # Ticket fields alone also cannot convince the worker.
                tampered = await writer.get(Task, forged)
                attempt = (await writer.scalars(select(TaskAttempt).where(TaskAttempt.task_id == forged))).one()
                assert tampered is not None and tampered.data is not None and tampered.status == TaskStatus.ERROR
                assert tampered.revision == tampered_revision and tampered.attempt_count == 1 and attempt.data is not None
                tampered.status = TaskStatus.DISPATCH
                tampered.data = {**tampered.data, "_standalone_manual_retry":{
                    "attempt":str(attempt.id), "run":str(false_run), "generation":1,
                    "binding":attempt.data["agent_run"]["binding"],
                }}
                # A rejected HTTP action must not emit anything before the sentinel.
                await writer.execute(text("SELECT pg_notify('galaris_task_control','synthetic rejected fence')"))
            assert await asyncio.wait_for(anext(notifications), 4) == "synthetic rejected fence"
            await expect(await launch(forged), "ineligible", 3)
            assert not wire.received

            first, second = await asyncio.gather(
                http.post(path, headers=agent.headers, json=body),
                http.post(path, headers=agent.headers, json=body),
            )
            accepted, rejected = sorted((first, second), key=lambda response: response.status_code)
            assert accepted.status_code == 200 and rejected.status_code == 409, (first.text, second.text)
            snapshot = accepted.json()
            assert snapshot["id"] == str(subject) and snapshot["revision"] == revision + 1
            assert snapshot["status"] == snapshot["outcome"] == "DISPATCH" and snapshot["execution_result"] is None
            assert snapshot["data"]["_agent_run_identity"] == old_receipt["agent_run"]
            assert "_standalone_manual_retry" not in snapshot["data"]
            assert await asyncio.wait_for(anext(notifications), 4) == f"resume:{subject}"
            await arrived(wire)
            async with committed_database() as reader:
                live = await reader.get(Task, subject)
                assert live is not None and live.status == TaskStatus.EXEC and live.lease_token != old_lease
                assert "_standalone_manual_retry" not in live.data
                assert live.attempt_count == 2 and live.data["_agent_run_identity"] != old_receipt["agent_run"]
                live_revision, live_lease = live.revision, live.lease_token
            blocked = await http.post(path, headers=agent.headers, json={"expected_revision":live_revision})
            reference = await legacy.post(path, headers=agent.headers, json={"expected_revision":live_revision})
            assert blocked.status_code == reference.status_code == 409 and blocked.json() == reference.json()
            async with committed_database.begin() as writer:
                live = await writer.get(Task, subject)
                assert live is not None and live.revision == live_revision and live.lease_token == live_lease
                await writer.execute(text("SELECT pg_notify('galaris_task_control','synthetic active fence')"))
            assert await asyncio.wait_for(anext(notifications), 4) == "synthetic active fence"
            assert wire.received == ["Synthetic safely retriable objective."]
            wire.release.set()
            async with asyncio.timeout(8):
                while True:
                    async with committed_database() as reader:
                        settled = await reader.get(Task, subject)
                        if settled is not None and settled.status == TaskStatus.SUCCESS:
                            assert settled.attempt_count == 2 and settled.lease_token is None
                            completed = (await reader.scalars(select(LLMCall).where(LLMCall.task_id == subject))).one()
                            attempts = list(await reader.scalars(select(TaskAttempt)
                                .where(TaskAttempt.task_id == subject).order_by(TaskAttempt.attempt_number)))
                            assert len(attempts) == 2 and completed.task_attempt_id == attempts[1].id
                            assert completed.upstream_request_id == "resp_synthetic_standalone"
                            assert attempts[0].id == old_id and attempts[0].status == "ERROR"
                            assert attempts[0].data == old_receipt and attempts[0].finished_at == old_end
                            assert attempts[0].lease_token == old_lease and attempts[0].error == old_error
                            break
                    await asyncio.sleep(0.03)
            assert wire.received == ["Synthetic safely retriable objective."]
        finally:
            wire.release.set()


@pytest.mark.asyncio
async def test_retry_never_creates_a_second_slot_for_a_submitted_failed_attempt(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    received: list[object] = []

    async def unusable_response(request: web.Request) -> web.Response:
        received.append(await request.json())
        return web.json_response({"error":"synthetic response failure after submission"}, status=503)

    stub = web.Application()
    stub.router.add_post("/v1/responses", unusable_response)
    runner = web.AppRunner(stub)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with _standalone(settings.POSTGRES_DB) as http:
            task_id = await submit(http, agent, "Synthetic already submitted objective.")
            await expect(await launch(task_id), "failed", 1)
        async with committed_database() as reader:
            task = await reader.get(Task, task_id)
            original = (await reader.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).one()
            assert task is not None and task.status == TaskStatus.ERROR and task.lease_token is None
            assert task.attempt_count == 1 and original.status == "error" and len(received) == 1
            revision, call_id = task.revision, original.id
        async with scheduler() as (_, http):
            rejected = await http.post(f"/api/tasks/{task_id}/retry", headers=agent.headers, json={"expected_revision":revision})
            assert rejected.status_code == 501, rejected.text
            await expect(await launch(task_id), "immutable")
        async with committed_database() as reader:
            task = await reader.get(Task, task_id)
            calls = list(await reader.scalars(select(LLMCall.id).where(LLMCall.task_id == task_id)))
            assert task is not None and task.status == TaskStatus.ERROR and task.revision == revision
            assert task.attempt_count == 1 and task.lease_token is None and calls == [call_id]
            assert len(received) == 1
    finally:
        await runner.cleanup()
