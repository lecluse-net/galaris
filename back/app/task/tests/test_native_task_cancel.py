"""The revisioned cancellation command is not force-termination or a tree pause."""

import asyncio
import signal
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_call_recovery import call_is, controlled_scheduler, provider
from app.task.tests.test_standalone_task_scheduler import submit
from app.task.tests.test_standalone_task_worker import configure_agent
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_native_task_cancel_preserves_revision_scope_and_does_not_cancel_children(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    root_id, legacy_id, child_id, unmanaged_id, unmanaged_lease = (uuid4() for _ in range(5))
    now = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        owner, neighbor, reader = (User(email=f"native-cancel-{name}@example.test", is_active=True,
            hashed_password="unused", language="fr") for name in ("owner", "neighbor", "reader"))
        title = Title(label="Synthetic cancellation fixture", gender="N")
        writer.add_all([owner, neighbor, reader, title])
        await writer.flush()
        for user, code in ((owner, "TASK_EDIT"), (neighbor, "TASK_EDIT"), (reader, "TASK_ACCESS")):
            await grant_privileges(writer, user.id, code)
        agent = Agent(user_id=owner.id, title_id=title.id, code="synthetic-cancel-owner",
            first_name="Synthetic", last_name="Operator")
        writer.add(agent)
        await writer.flush()
        root, legacy_task = (Task(id=id, label="Synthetic cancellable Task", agent_id=agent.id,
            status=TaskStatus.PLAN, paused=True, next_attempt_at=now,
            data={"pause_reasons": ["await", "user"], "durable": "preserve this evidence"}) for id in (root_id, legacy_id))
        writer.add_all([root, legacy_task])
        await writer.flush()
        child = Task(id=child_id, parent_id=root_id, label="Synthetic independent plan child",
            agent_id=agent.id, status=TaskStatus.DISPATCH, data={"durable": "child evidence"})
        unmanaged = Task(id=unmanaged_id, label="Synthetic remote actor", agent_id=agent.id,
            status=TaskStatus.EXEC, lease_token=unmanaged_lease, lease_owner="synthetic-other-worker",
            lease_expires_at=now + timedelta(minutes=5), data={"_agent_run_checkpoint": {"state": "managed"}})
        writer.add_all([child, unmanaged])
        await writer.flush()
        current_revision, child_revision, unmanaged_revision = root.revision, child.revision, unmanaged.revision

        def auth(user: User) -> dict[str, str]:
            token = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version})
            return {"Authorization": f"Bearer {token}"}

        owner_auth, neighbor_auth, reader_auth = [auth(user) for user in (owner, neighbor, reader)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        url, reference_url = (f"/api/tasks/{id}/cancel" for id in (root_id, legacy_id))
        request = {"expected_revision": current_revision}
        stale = {"expected_revision": current_revision + 1}
        candidate = await native.post(url, headers=owner_auth, json=stale)
        reference = await legacy.post(reference_url, headers=owner_auth, json=stale)
        assert candidate.status_code == reference.status_code == 409, (candidate.text, reference.text)
        assert candidate.json() == reference.json()
        for headers, status in ((None, 401), (reader_auth, 403), (neighbor_auth, 404)):
            candidate = await native.post(url, headers=headers, json=request)
            reference = await legacy.post(reference_url, headers=headers, json=request)
            assert candidate.status_code == reference.status_code == status
            assert candidate.json() == reference.json()
        invalid = {**request, "force": True}
        candidate = await native.post(url, headers=owner_auth, json=invalid)
        reference = await legacy.post(reference_url, headers=owner_auth, json=invalid)
        assert candidate.status_code == reference.status_code == 422 and candidate.json() == reference.json()
        refused = await native.post(f"/api/tasks/{unmanaged_id}/cancel", headers=owner_auth,
                                    json={"expected_revision": unmanaged_revision})
        assert refused.status_code == 501, refused.text

        cancelled = await native.post(url, headers=owner_auth, json=request)
        reference = await legacy.post(reference_url, headers=owner_auth, json=request)
        assert cancelled.status_code == reference.status_code == 200, (cancelled.text, reference.text)
        candidate_body, reference_body = cancelled.json(), reference.json()
        for key in ("status", "revision", "paused", "data", "feedback", "last_error", "next_attempt_at", "updated_by"):
            assert candidate_body.get(key) == reference_body.get(key), key
        assert candidate_body["status"] == "ERROR" and not candidate_body["paused"]
        assert candidate_body["data"] == {"durable": "preserve this evidence"}
        assert candidate_body["revision"] == current_revision + 1
        assert not cancelled.headers.get("X-Task-Cancel-State")

        for command in (request, stale):
            candidate = await native.post(url, headers=owner_auth, json=command)
            reference = await legacy.post(reference_url, headers=owner_auth, json=command)
            assert candidate.status_code == reference.status_code == 409
            assert candidate.json() == reference.json()

    async with committed_database() as reader_db:
        root, child = await reader_db.get(Task, root_id), await reader_db.get(Task, child_id)
        assert root is not None and child is not None
        assert root.status == TaskStatus.ERROR and root.next_attempt_at is None and not root.cancel_requested
        assert root.last_error == root.feedback == "Tâche annulée par un utilisateur."
        assert root.deleted_at is None and root.lease_token is None
        assert child.status == TaskStatus.DISPATCH and child.revision == child_revision
        assert child.data == {"durable": "child evidence"}
        unmanaged = await reader_db.get(Task, unmanaged_id)
        assert unmanaged is not None and unmanaged.lease_token == unmanaged_lease
        assert unmanaged.revision == unmanaged_revision and unmanaged.status == TaskStatus.EXEC
        assert not unmanaged.cancel_requested and unmanaged.last_error is None


async def stop_receipt(factory: async_sessionmaker[AsyncSession], attempt_id: UUID) -> TaskAttempt:
    async with asyncio.timeout(7):
        while True:
            async with factory() as reader:
                attempt = await reader.get(TaskAttempt, attempt_id)
                if attempt is not None and attempt.finished_at is not None:
                    return attempt
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize("race", ["streaming", "before_headers", "terminal_receipt", "replaced"])
async def test_native_task_cancel_confirms_its_own_local_stop_without_touching_a_replacement_lease(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, race: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with provider(unused_tcp_port, withhold_headers=race == "before_headers") as wire:
        async with _standalone(settings.POSTGRES_DB) as controls, controlled_scheduler(wire) as (process, http):
            task_id = await submit(http, agent, "One request with a durable native cancellation.")
            endpoint = f"/api/tasks/{task_id}"
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            physical = await call_is(committed_database, task_id, "running")
            assert physical.task_attempt_id is not None
            async with committed_database() as reader:
                current = await reader.get(Task, task_id)
                assert current is not None and current.lease_token is not None
                lease, revision = current.lease_token, current.revision

            process.send_signal(signal.SIGSTOP)
            stopped = True
            replacement = uuid4()
            try:
                command = {"expected_revision": revision}
                response = await controls.post(f"{endpoint}/cancel", headers=agent.headers, json=command)
                assert response.status_code == 200 and response.headers.get("X-Task-Cancel-State") == "pending", response.text
                assert response.json()["status"] == "ERROR" and not response.json()["paused"]
                assert response.json()["revision"] == revision + 1
                double = await controls.post(f"{endpoint}/cancel", headers=agent.headers, json=command)
                assert double.status_code == 409 and "current revision" in double.json()["detail"]
                extra = await controls.post(f"{endpoint}/recover-call", headers=agent.headers, json={
                    "run_id": str(physical.agent_run_id), "request_id": str(uuid4()), "expected_control_version": 0,
                })
                assert extra.status_code == 409, extra.text
                assert (await controls.delete(endpoint, headers=agent.headers)).status_code in {409, 501}
                async with committed_database() as reader:
                    current, attempt = await reader.get(Task, task_id), await reader.get(TaskAttempt, physical.task_attempt_id)
                    call = await reader.get(LLMCall, physical.id)
                    assert current is not None and current.lease_token == lease and current.cancel_requested
                    assert current.last_error == current.feedback == "Task cancelled by a user."
                    assert current.deleted_at is None and current.status == TaskStatus.ERROR
                    assert attempt is not None and attempt.status == "CLAIMED" and attempt.finished_at is None
                    assert attempt.data and "cancel_stop_ack" not in attempt.data
                    assert "archive_stop_request" not in attempt.data and "call_recovery" not in attempt.data
                    assert attempt.data["cancel_stop_lease"] == str(lease)
                    operation = attempt.data["cancel_stop_request"]
                    assert call is not None and call.status == "running"
                    assert await reader.get(LLMProviderPermit, call.id) is not None
                assert not wire.closed.is_set()

                if race == "terminal_receipt":
                    async with committed_database.begin() as locker:
                        await locker.scalar(select(Task.id).where(Task.id == task_id).with_for_update())
                        wire.release.set()
                        process.send_signal(signal.SIGCONT)
                        stopped = False
                        durable = await call_is(committed_database, task_id, "completed")
                        assert durable.response_text == "A verified answer" and durable.total_tokens == 12
                elif race == "replaced":
                    # Fault injection models a replacement fence, not a second
                    # physical admission: the occupied old slot is never replayed.
                    async with committed_database.begin() as writer:
                        current, attempt = await writer.get(Task, task_id), await writer.get(TaskAttempt, physical.task_attempt_id)
                        assert current is not None and attempt is not None
                        current.lease_token = attempt.lease_token = replacement
                    process.send_signal(signal.SIGCONT)
                    stopped = False
                    with pytest.raises(TimeoutError):
                        await asyncio.wait_for(wire.closed.wait(), 0.3)
                    wire.release.set()
                    await call_is(committed_database, task_id, "completed")
                    async with committed_database() as reader:
                        current, attempt = await reader.get(Task, task_id), await reader.get(TaskAttempt, physical.task_attempt_id)
                        assert current is not None and current.lease_token == replacement and current.cancel_requested
                        assert attempt is not None and attempt.lease_token == replacement and attempt.finished_at is None
                        assert attempt.data and attempt.data["cancel_stop_request"] == operation
                        assert "cancel_stop_ack" not in attempt.data and attempt.data["cancel_stop_lease"] == str(lease)
                    assert wire.prompts == ["One request with a durable native cancellation."]
                    return
            finally:
                if stopped:
                    process.send_signal(signal.SIGCONT)

            preserves_success = race == "terminal_receipt"
            if not preserves_success:
                async with asyncio.timeout(7):
                    await wire.closed.wait()
            acknowledged = await stop_receipt(committed_database, physical.task_attempt_id)
            assert acknowledged.status == "CANCELLED" and not acknowledged.retryable
            assert acknowledged.data and acknowledged.data["cancel_stop_ack"] == operation
            assert acknowledged.data["local_execution_stopped"] is True and "force_terminated" not in acknowledged.data
            async with committed_database() as reader:
                current = await reader.get(Task, task_id)
                call = await reader.get(LLMCall, physical.id)
                assert current is not None and current.status == TaskStatus.ERROR and current.deleted_at is None
                assert current.revision == revision + 2 and current.attempt_count == 1
                assert current.lease_token is None and current.lease_owner is None and not current.cancel_requested
                assert current.execution_result is None and current.last_error == "Task cancelled by a user."
                assert call is not None and await reader.get(LLMProviderPermit, call.id) is None
                assert call.status == ("completed" if preserves_success else "cancelled")
                assert call.finish_reason == ("completed" if preserves_success else "task_cancel")
                assert call.total_tokens == (12 if preserves_success else 0)
                assert call.response_text == ("A verified answer" if preserves_success else "")
                assert len((await reader.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()) == 1
            assert wire.prompts == ["One request with a durable native cancellation."]
