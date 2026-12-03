"""A DELETE waits for physical local transport closure, not just a lost lease."""

import asyncio
import signal
from datetime import UTC, datetime
from uuid import UUID

import pytest
from sqlalchemy import delete, select, update
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_call_recovery import (
    active_command, controlled_scheduler, login, provider, request_stop,
)
from app.task.tests.test_standalone_task_scheduler import outcome, submit
from app.task.tests.test_standalone_task_worker import configure_agent
from core.authorize import Assignment
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user.models import UserRefreshSession


async def receipt(factory: async_sessionmaker[AsyncSession], task: UUID, field: str) -> TaskAttempt:
    async with asyncio.timeout(5):
        while True:
            async with factory() as db:
                attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task))).one()
                if attempt.data.get(field):
                    return attempt
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize("while_blocked", ["headers", "stream", "worker_unavailable", "queued_recovery"])
async def test_archive_waits_for_exact_real_provider_transport(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, while_blocked: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port, email_domain="example.com")
    async with provider(unused_tcp_port, withhold_headers=while_blocked == "headers") as wire:
        async with _standalone(settings.POSTGRES_DB) as admission, controlled_scheduler(wire) as (worker, http):
            owner, headers = await login(committed_database, admission, owner=agent.owner)
            task = await submit(http, agent, "Keep the synthetic provider response open.")
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            path = f"/api/tasks/{task}"
            assert (await admission.delete(path)).status_code == 401 and not wire.closed.is_set()
            async with committed_database() as db:
                current = await db.get(Task, task)
                physical = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task))).one()
                assert current is not None and current.lease_token is not None and physical.status == "running"
                lease, call = current.lease_token, physical.id
                assert await db.get(LLMProviderPermit, call) is not None

            archived = None
            if while_blocked == "queued_recovery":
                worker.send_signal(signal.SIGSTOP)
                try:
                    manual = await active_command(committed_database, task)
                    await request_stop(admission, task, manual, headers)
                    waiting = asyncio.create_task(admission.delete(path, headers=headers, timeout=7))
                    await receipt(committed_database, task, "archive_stop_request")
                finally:
                    worker.send_signal(signal.SIGCONT)
                archived = await waiting
            elif while_blocked == "worker_unavailable":
                worker.send_signal(signal.SIGSTOP)
                try:
                    pending = await admission.delete(path, headers=headers, timeout=7)
                    assert pending.status_code == 409, pending.text
                    assert not wire.closed.is_set() and not wire.release.is_set()
                    async with committed_database() as db:
                        current = await db.get(Task, task)
                        assert current is not None and current.cancel_requested and current.lease_token == lease
                        assert current.status == TaskStatus.EXEC and current.deleted_at is None
                        attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task))).one()
                        operation = attempt.data["archive_stop_request"]
                        assert attempt.data.get("archive_stop_ack") is None
                finally:
                    worker.send_signal(signal.SIGCONT)
                async with asyncio.timeout(4):
                    await wire.closed.wait()
                # TCP closure is separate from the durable receipt. Wait for
                # the original request's receipt, never send a replacement.
                accepted = await receipt(committed_database, task, "archive_stop_ack")
                assert accepted.data["archive_stop_ack"] == operation
            if archived is None:
                archived = await admission.delete(path, headers=headers, timeout=7)
            assert archived.status_code == 204, archived.text
            async with asyncio.timeout(4):
                await wire.closed.wait()
            assert not wire.release.is_set() and wire.prompts == ["Keep the synthetic provider response open."]
            assert (await admission.get(path, headers=headers)).status_code == 404
            assert (await admission.delete(path, headers=headers)).status_code == 404
            async with committed_database() as db:
                saved = (await db.scalars(select(Task).where(Task.id == task)
                    .execution_options(include_historized=True))).one()
                attempt = (await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task))).one()
                stopped = await db.get(LLMCall, call)
                assert saved.deleted_by == owner and saved.status == TaskStatus.ERROR and saved.lease_token is None
                assert saved.execution_result is None and not saved.cancel_requested and saved.attempt_count == 1
                assert attempt.lease_token == lease and attempt.status == "CANCELLED" and attempt.finished_at is not None
                assert attempt.data["archive_stop_request"] == attempt.data["archive_stop_ack"]
                assert attempt.data["force_terminated"] is True
                if while_blocked == "queued_recovery":
                    assert attempt.data["call_recovery"]["request_id"] == manual["request_id"]
                    assert attempt.data["call_recovery"]["state"] == "refused"
                assert stopped is not None and stopped.status == "cancelled" and stopped.finish_reason == "task_archive"
                assert stopped.task_attempt_id == attempt.id and not stopped.response_text
                assert await db.get(LLMProviderPermit, call) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("revoke", ["assignment", "session"])
async def test_archive_cannot_close_transport_for_a_revoked_initiator(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, revoke: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port, email_domain="example.com")
    async with provider(unused_tcp_port, withhold_headers=False) as wire:
        async with _standalone(settings.POSTGRES_DB) as admission, controlled_scheduler(wire) as (worker, http):
            # Separate authorized editor so revoking its action does not revoke
            # the original Task requester's admission or its normal finish.
            editor, headers = await login(committed_database, admission)
            task = await submit(http, agent, "Keep the authorized task running after an archive refusal.")
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            worker.send_signal(signal.SIGSTOP)
            pending = asyncio.create_task(admission.delete(f"/api/tasks/{task}", headers=headers, timeout=7))
            try:
                command = await receipt(committed_database, task, "archive_stop_request")
                async with committed_database.begin() as db:
                    if revoke == "assignment":
                        await db.execute(delete(Assignment).where(Assignment.user_id == editor))
                    else:
                        await db.execute(update(UserRefreshSession).where(UserRefreshSession.user_id == editor)
                                         .values(revoked_at=datetime.now(UTC)))
            finally:
                worker.send_signal(signal.SIGCONT)
            rejected = await pending
            assert rejected.status_code == (403 if revoke == "assignment" else 401), rejected.text
            refused = await receipt(committed_database, task, "archive_stop_refused")
            assert refused.data["archive_stop_refused"] == command.data["archive_stop_request"]
            assert refused.data.get("archive_stop_ack") is None and not wire.closed.is_set()
            wire.release.set()
            persisted, call = await outcome(committed_database, task, TaskStatus.SUCCESS)
            assert persisted.deleted_at is None and not persisted.cancel_requested and call.status == "completed"
            assert wire.prompts == ["Keep the authorized task running after an archive refusal."]
