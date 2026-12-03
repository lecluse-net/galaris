"""Acknowledge manual recovery only after closing the real Responses transport."""

import asyncio
import signal
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from datetime import UTC, datetime
from uuid import UUID, uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import delete, select, text, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_task_scheduler import outcome, scheduler, submit
from app.task.tests.test_standalone_task_worker import configure_agent, event
from core.authorize import Assignment
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password
from tests.authorization_fixtures import grant_privileges


class SlowResponses:
    def __init__(self, *, withhold_headers: bool) -> None:
        self.withhold_headers = withhold_headers
        self.arrived = asyncio.Event()
        self.closed = asyncio.Event()
        self.release = asyncio.Event()
        self.prompts: list[str] = []

    async def responses(self, request: web.Request) -> web.StreamResponse:
        assert request.headers.get("Authorization") == "Bearer synthetic-standalone-key"
        body = await request.json()
        self.prompts.append(body["input"][-1]["content"])
        transport = request.transport
        assert transport is not None
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        if not self.withhold_headers:
            await response.prepare(request)
            await response.write(event({"type": "response.output_text.delta", "output_index": 0,
                                         "delta": "A verified answer"}))
        self.arrived.set()
        while not self.release.is_set():
            if transport.is_closing():
                self.closed.set()
                return response
            try:
                await asyncio.wait_for(self.release.wait(), 0.02)
            except TimeoutError:
                continue
        if transport.is_closing():
            self.closed.set()
            return response
        if self.withhold_headers:
            await response.prepare(request)
            await response.write(event({"type": "response.output_text.delta", "output_index": 0,
                                         "delta": "A verified answer"}))
        await response.write(event({
            "type": "response.completed",
            "response": {
                "id": "resp_synthetic_recovery", "status": "completed", "output": [],
                "usage": {"input_tokens": 8, "output_tokens": 4, "total_tokens": 12,
                          "input_tokens_details": {"cached_tokens": 3}},
            },
        }))
        await response.write_eof()
        return response


@asynccontextmanager
async def provider(port: int, *, withhold_headers: bool) -> AsyncIterator[SlowResponses]:
    wire = SlowResponses(withhold_headers=withhold_headers)
    app = web.Application()
    app.router.add_post("/v1/responses", wire.responses)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield wire
    finally:
        wire.release.set()
        await runner.cleanup()


@asynccontextmanager
async def controlled_scheduler(
    wire: SlowResponses,
) -> AsyncIterator[tuple[asyncio.subprocess.Process, httpx.AsyncClient]]:
    async with scheduler() as running:
        try:
            yield running
        finally:
            # Preserve the first failure if a control receipt assertion fails
            # while the fixture's provider is still holding the sole HTTP slot.
            wire.release.set()


async def login(
    factory: async_sessionmaker[AsyncSession], http: httpx.AsyncClient, *, owner: int | None = None,
) -> tuple[int, dict[str, str]]:
    password = "Synthetic operator tests a paused blue lantern 14"
    hashed = encrypt_password(password)
    async with factory.begin() as db:
        if owner is None:
            user = User(email=f"recovery-supervisor-{uuid4().hex}@example.com",
                        hashed_password=hashed, is_active=True, language="en")
            db.add(user)
            await db.flush()
            await grant_privileges(db, user.id, "TASK_EDIT", "TASK_ACCESS", "AGENT_MANAGE_ALL")
        else:
            user = await db.get(User, owner)
            assert user is not None
            user.hashed_password = hashed
        user_id, email = user.id, user.email
    response = await http.post("/api/auth/login-json", json={"email": email, "password": password})
    assert response.status_code == 200, response.text
    return user_id, {"Authorization": f"Bearer {response.json()['access_token']}"}


async def active_command(factory: async_sessionmaker[AsyncSession], task: UUID) -> dict[str, str | int]:
    async with asyncio.timeout(6):
        while True:
            async with factory() as db:
                row = await db.get(Task, task)
                trace = (row.data or {}).get("_agent_run_identity") if row is not None else None
                if trace and trace.get("request_run_id"):
                    assert trace.get("local_interrupt") is True and trace.get("call_recovery") is True
                    return {
                        "run_id": trace["request_run_id"], "request_id": str(uuid4()), "expected_control_version": 0,
                    }
            await asyncio.sleep(0.02)


async def request_stop(
    http: httpx.AsyncClient, task: UUID, command: dict[str, str | int], headers: dict[str, str],
) -> None:
    response = await http.post(f"/api/tasks/{task}/recover-call", headers=headers, json=command)
    assert response.status_code == 200, response.text
    assert response.json() == {
        "run_id": command["run_id"], "request_id": command["request_id"], "version": 1, "state": "requested",
    }


async def receipt(factory: async_sessionmaker[AsyncSession], task: UUID, state: str) -> TaskAttempt:
    async with asyncio.timeout(7):
        while True:
            async with factory() as db:
                attempt = await db.scalar(select(TaskAttempt).where(TaskAttempt.task_id == task))
                if attempt is not None and (attempt.data or {}).get("call_recovery", {}).get("state") == state:
                    return attempt
            await asyncio.sleep(0.025)


async def call_is(factory: async_sessionmaker[AsyncSession], task: UUID, status: str) -> LLMCall:
    async with asyncio.timeout(6):
        while True:
            async with factory() as db:
                call = await db.scalar(select(LLMCall).where(LLMCall.task_id == task))
                if call is not None and call.status == status:
                    return call
            await asyncio.sleep(0.025)


@pytest.mark.asyncio
@pytest.mark.parametrize("when", ["before", "in_flight", "waiting_headers", "after", "revoked_role", "revoked_session"])
async def test_manual_recovery_closes_only_the_authorized_live_responses_stream(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, when: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port, email_domain="example.com")
    async with provider(unused_tcp_port, withhold_headers=when == "waiting_headers") as wire:
        async with _standalone(settings.POSTGRES_DB) as admission, controlled_scheduler(wire) as (process, http):
            controlled_by_other = when in {"after", "revoked_role", "revoked_session"}
            editor, headers = await login(committed_database, admission, owner=None if controlled_by_other else agent.owner)
            if when == "before":
                async with committed_database.begin() as blocker:
                    # Only the physical provider admission takes this lock.
                    await blocker.execute(text("SELECT id FROM llm_providers WHERE id=:provider FOR NO KEY UPDATE"),
                                          {"provider": agent.provider})
                    task = await submit(http, agent, "One recoverable call.")
                    command = await active_command(committed_database, task)
                    async with committed_database() as db:
                        assert await db.scalar(select(LLMCall.id).where(LLMCall.task_id == task)) is None
                    await request_stop(admission, task, command, headers)
                    assert not wire.arrived.is_set()
            else:
                task = await submit(http, agent, "One recoverable call.")
                async with asyncio.timeout(7):
                    await wire.arrived.wait()
                command = await active_command(committed_database, task)
                if when == "after":
                    async with committed_database.begin() as blocker:
                        # Applying the completed result waits here, but the
                        # provider ledger and the global controller do not.
                        await blocker.execute(text("SELECT id FROM users WHERE id=:id FOR UPDATE"), {"id": agent.owner})
                        wire.release.set()
                        await call_is(committed_database, task, "completed")
                        await request_stop(admission, task, command, headers)
                elif when.startswith("revoked_"):
                    process.send_signal(signal.SIGSTOP)
                    try:
                        await request_stop(admission, task, command, headers)
                        async with committed_database.begin() as db:
                            if when == "revoked_role":
                                await db.execute(delete(Assignment).where(Assignment.user_id == editor))
                            else:
                                await db.execute(update(UserRefreshSession).where(
                                    UserRefreshSession.user_id == editor,
                                ).values(revoked_at=datetime.now(UTC)))
                    finally:
                        process.send_signal(signal.SIGCONT)
                else:
                    await request_stop(admission, task, command, headers)

            stopped = when in {"in_flight", "waiting_headers"}
            attempt = await receipt(committed_database, task, "accepted" if stopped else "refused")
            assert attempt.data["call_recovery"]["version"] == 1
            assert attempt.data["call_recovery"]["request_id"] == command["request_id"]
            if stopped:
                # The stub never got permission to send its terminal event.
                # This observes actual TCP closure, not just the ledger label.
                async with asyncio.timeout(4):
                    await wire.closed.wait()
                assert not wire.release.is_set()
            else:
                if when != "after":
                    assert not wire.closed.is_set()
                wire.release.set()
            result, call = await outcome(committed_database, task, TaskStatus.ERROR if stopped else TaskStatus.SUCCESS)
            assert call.task_attempt_id == attempt.id and str(call.agent_run_id) == command["run_id"]
            assert call.status == ("cancelled" if stopped else "completed")
            if stopped:
                assert call.finish_reason == "manual_call_recovery" and not call.response_text
                assert "one-call budget" in result.execution_result["result"]
            else:
                assert result.execution_result["result"] == "A verified answer"
            assert wire.prompts == ["One recoverable call."]
            async with committed_database() as db:
                assert await db.get(LLMProviderPermit, call.id) is None


async def wait_blocked(
    factory: async_sessionmaker[AsyncSession], pid: int, application_name: str,
) -> int:
    async with asyncio.timeout(6):
        while True:
            async with factory() as db:
                waiting = await db.scalar(text(
                    "SELECT pid FROM pg_stat_activity WHERE application_name=:application "
                    "AND :blocker=ANY(pg_blocking_pids(pid)) LIMIT 1",
                ), {"application": application_name, "blocker": pid})
                if waiting is not None:
                    return waiting
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
async def test_manual_recovery_receipt_survives_loss_of_task_completion_ack(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port, email_domain="example.com")
    # A disposable DB trigger gates the atomic acceptance transaction while
    # a second transaction queues for its Task row. The second is guaranteed
    # to hold the row after the receipt commits and before Task finalization.
    async with committed_database.begin() as db:
        await db.execute(text("""
            CREATE FUNCTION public.hold_synthetic_recovery_ack() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF NEW.data#>>'{call_recovery,state}' = 'accepted'
                    AND OLD.data#>>'{call_recovery,state}' IS DISTINCT FROM 'accepted' THEN
                    PERFORM pg_advisory_xact_lock(1163612294);
                END IF;
                RETURN NEW;
            END; $$;
        """))
        await db.execute(text("""
            CREATE TRIGGER hold_synthetic_recovery_ack AFTER UPDATE OF data ON public.task_attempts
            FOR EACH ROW EXECUTE FUNCTION public.hold_synthetic_recovery_ack()
        """))
    async with provider(unused_tcp_port, withhold_headers=False) as wire:
        async with _standalone(settings.POSTGRES_DB) as admission, controlled_scheduler(wire) as (process, http):
            _, headers = await login(committed_database, admission, owner=agent.owner)
            task = await submit(http, agent, "One interrupted call survives restart.")
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            command = await active_command(committed_database, task)
            async with committed_database.begin() as keep_fenced:
                await keep_fenced.execute(text("SET LOCAL application_name='synthetic-recovery-ack-waiter'"))
                async with committed_database.begin() as gate:
                    pid = await gate.scalar(text("SELECT pg_backend_pid()"))
                    assert pid is not None
                    await gate.execute(text("SELECT pg_advisory_xact_lock(1163612294)"))
                    await request_stop(admission, task, command, headers)
                    writer = await wait_blocked(committed_database, pid, "galaris-standalone-task-recovery")
                    queued = asyncio.create_task(keep_fenced.execute(
                        text("SELECT id FROM tasks WHERE id=:id FOR NO KEY UPDATE"), {"id": task},
                    ))
                    await wait_blocked(committed_database, writer, "synthetic-recovery-ack-waiter")
                async with asyncio.timeout(5):
                    await queued
                prior = await receipt(committed_database, task, "accepted")
                original = await call_is(committed_database, task, "cancelled")
                assert process.returncode is None
                process.kill()
                await process.wait()
        async with committed_database.begin() as db:
            await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=:id"),
                             {"id": task})

        async with scheduler():
            result, call = await outcome(committed_database, task, TaskStatus.ERROR)
            assert not result.execution_result["success"]
            assert call.id == original.id and call.task_attempt_id == original.task_attempt_id == prior.id
            assert (await receipt(committed_database, task, "accepted")).data["call_recovery"] == prior.data["call_recovery"]
        assert wire.prompts == ["One interrupted call survives restart."]


@pytest.mark.asyncio
async def test_manual_recovery_does_not_claim_a_local_stop_after_the_worker_died(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port, email_domain="example.com")
    async with provider(unused_tcp_port, withhold_headers=False) as wire:
        async with _standalone(settings.POSTGRES_DB) as admission, controlled_scheduler(wire) as (process, http):
            _, headers = await login(committed_database, admission, owner=agent.owner)
            task = await submit(http, agent, "One call with a pending manual recovery.")
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            original = await call_is(committed_database, task, "running")
            command = await active_command(committed_database, task)
            process.send_signal(signal.SIGSTOP)
            try:
                await request_stop(admission, task, command, headers)
                queued = await receipt(committed_database, task, "requested")
                assert not wire.closed.is_set()
            finally:
                process.kill()
                await process.wait()
        async with committed_database.begin() as db:
            await db.execute(text("UPDATE tasks SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=:id"),
                             {"id": task})
        async with scheduler():
            result, call = await outcome(committed_database, task, TaskStatus.ERROR)
            refused = await receipt(committed_database, task, "refused")
            assert not result.execution_result["success"] and call.status == "error"
            assert original.id == call.id and call.task_attempt_id == refused.id == queued.id
            assert refused.data["call_recovery"]["request_id"] == command["request_id"]
        assert wire.prompts == ["One call with a pending manual recovery."]
