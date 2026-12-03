"""Pause and resume via Axum without inventing a worker stop acknowledgement."""

import asyncio
import signal
from contextlib import AsyncExitStack, aclosing
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncEngine, AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.llm.models import LLMCall, LLMProviderPermit
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_standalone_call_recovery import call_is, controlled_scheduler, provider as slow_provider
from app.task.tests.test_standalone_task_scheduler import arrived, outcome, provider, scheduler, submit
from app.task.tests.test_standalone_task_worker import configure_agent
from core.database import middleware as database_middleware, postgres_notification_stream
from core.http.tests.test_native_http import _standalone
from core.settings import settings
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges


@pytest.mark.asyncio
async def test_native_tree_http_preserves_held_descendants_and_commit_scoped_updates(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    root_id, child_id, terminal_id, missing, retired_id, hidden_id = (uuid4() for _ in range(6))
    leased_id, attempt_id, lease = (uuid4() for _ in range(3))
    now = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        owner, neighbor, reader = (User(email=f"native-tree-{name}@example.test", is_active=True,
            hashed_password="unused", language="en") for name in ("owner", "neighbor", "reader"))
        title = Title(label="Synthetic Task tree", gender="N")
        writer.add_all([owner, neighbor, reader, title])
        await writer.flush()
        for user, code in ((owner, "TASK_EDIT"), (neighbor, "TASK_EDIT"), (reader, "TASK_ACCESS")):
            await grant_privileges(writer, user.id, code)
        owned, foreign = (Agent(user_id=user.id, title_id=title.id, code=f"synthetic-tree-{name}",
            first_name="Synthetic", last_name="Manager") for name, user in (("own", owner), ("other", neighbor)))
        writer.add_all([owned, foreign])
        await writer.flush()
        root = Task(id=root_id, label="Synthetic planning tree", agent_id=owned.id,
            status=TaskStatus.PLAN, plan={"cursor": 0}, paused=True, data={"pause_reasons": ["plan"]})
        leased = Task(id=leased_id, label="Synthetic fenced Task", agent_id=owned.id,
            status=TaskStatus.EXEC, lease_token=lease, lease_expires_at=now + timedelta(minutes=5))
        writer.add_all([root, leased])
        await writer.flush()
        child = Task(id=child_id, parent_id=root_id, label="Synthetic delegated Task", agent_id=foreign.id,
            status=TaskStatus.DISPATCH, paused=True, data={"pause_reasons": ["await"], "durable": "preserved"})
        terminal = Task(id=terminal_id, parent_id=root_id, agent_id=owned.id, label="Synthetic plan receipt",
            status=TaskStatus.SUCCESS, data={"plan_step": 0})
        retired = Task(id=retired_id, parent_id=root_id, agent_id=owned.id,
            label="Synthetic retired branch", deleted_at=now)
        writer.add_all([child, terminal, retired,
            TaskAttempt(id=attempt_id, task_id=leased_id, lease_token=lease, attempt_number=1,
                phase="EXEC", status="CLAIMED", worker_id="synthetic-other-worker"),
        ])
        await writer.flush()
        hidden = Task(id=hidden_id, parent_id=retired_id, agent_id=owned.id, label="Synthetic hidden branch")
        writer.add(hidden)
        await writer.flush()
        versions = {row.id: row.revision for row in (root, child, terminal, hidden, leased)}
        tokens = [create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version})
            for user in (owner, neighbor, reader)]

    async with (
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=5, trust_env=False) as http,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        AsyncExitStack() as stack,
    ):
        await expect_listener(endpoint, "socket_task_archival_listener")
        db_engine = committed_database.kw["bind"]
        assert isinstance(db_engine, AsyncEngine)
        stream = postgres_notification_stream(db_engine.url, "galaris_task_control")
        assert stream is not None
        notifications = await stack.enter_async_context(aclosing(stream))
        assert await asyncio.wait_for(anext(notifications), 6) is None  # LISTEN ready
        owner_auth, neighbor_auth, reader_auth = [{"Authorization": f"Bearer {token}"} for token in tokens]

        async def open_socket(token: str) -> Client:
            client = Client()
            client.socket.on("task.update", lambda payload: client.events.put_nowait(("task.update", payload)))
            return await stack.enter_async_context(client.connect(
                endpoint, {"token": token, "events": ["task.update"]}, ["polling", "websocket"],
            ))

        owner_socket, neighbor_socket = [await open_socket(token) for token in tokens[:2]]
        root_url = f"/api/tasks/{root_id}"
        leased_url = f"/api/tasks/{leased_id}"
        for action in ("pause", "resume"):
            assert (await http.post(f"{root_url}/{action}")).status_code == 401
            assert (await http.post(f"{root_url}/{action}", headers=reader_auth)).status_code == 403
            hidden_response = await http.post(f"{root_url}/{action}", headers=neighbor_auth)
            baseline = await legacy.post(f"{root_url}/{action}", headers=neighbor_auth)
            assert hidden_response.status_code == baseline.status_code == 404
            assert hidden_response.json() == baseline.json()
            assert (await http.post(f"/api/tasks/{missing}/{action}", headers=owner_auth)).status_code == 404
            assert (await http.post(f"{leased_url}/{action}", headers=owner_auth)).status_code == 501
        async with committed_database.begin() as writer:
            row, attempt = await writer.get(Task, leased_id), await writer.get(TaskAttempt, attempt_id)
            assert row is not None and attempt is not None
            assert row.lease_token == lease and row.status == TaskStatus.EXEC and not row.cancel_requested
            assert row.revision == versions[leased_id] and attempt.status == "CLAIMED"
            attempt.data = {"archive_transport_stop": "native-task-archive-stop/v1", "archive_stop_request": str(uuid4())}
            row.cancel_requested = True
            # A deferred trigger fails the transaction after the route has
            # already written both nodes and enqueued its notifications.
            await writer.execute(text("""
                CREATE FUNCTION synthetic_block_tree_commit() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    IF NEW.label = 'Synthetic delegated Task' AND NEW.paused THEN
                        RAISE EXCEPTION 'synthetic commit rejected';
                    END IF;
                    RETURN NEW;
                END $$
            """))
            await writer.execute(text("""
                CREATE CONSTRAINT TRIGGER synthetic_tree_commit_failure AFTER UPDATE ON public.tasks
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION synthetic_block_tree_commit()
            """))
        assert (await http.post(f"{leased_url}/pause", headers=owner_auth)).status_code == 409
        assert (await http.post(f"{root_url}/pause", headers=owner_auth)).status_code == 500
        await owner_socket.expect_no_event()
        await neighbor_socket.expect_no_event()

        async with committed_database.begin() as writer:
            rows = {task.id: task for task in await writer.scalars(select(Task).where(Task.id.in_(versions)))}
            assert rows[root_id].data == {"pause_reasons": ["plan"]}
            assert rows[child_id].data == {"pause_reasons": ["await"], "durable": "preserved"}
            for id in (root_id, child_id, terminal_id, hidden_id):
                assert rows[id].revision == versions[id]
            await writer.execute(text("DROP TRIGGER synthetic_tree_commit_failure ON public.tasks"))
            await writer.execute(text("DROP FUNCTION synthetic_block_tree_commit()"))
            await writer.execute(text("SELECT pg_notify('galaris_task_control', 'synthetic rollback fence')"))
        # A previously committed wake would arrive ahead of the sentinel.
        assert await asyncio.wait_for(anext(notifications), 3) == "synthetic rollback fence"

        async def apply(action: str, root_reasons: list[str], child_reasons: list[str], version: int) -> None:
            response = await http.post(f"{root_url}/{action}", headers=owner_auth)
            baseline = await legacy.post(f"{root_url}/{action}", headers=owner_auth)
            assert response.status_code == baseline.status_code == 200, (response.text, baseline.text)
            snapshot = response.json()
            assert snapshot == baseline.json()
            assert snapshot["id"] == str(root_id) and snapshot["status"] == "PLAN"
            assert snapshot["paused"] == bool(root_reasons)
            assert snapshot["revision"] == versions[root_id] + version
            expected_wake = "wake" if action == "pause" else f"resume:{root_id}"
            assert await asyncio.wait_for(anext(notifications), 3) == expected_wake
            assert await asyncio.wait_for(owner_socket.events.get(), 3) == ("task.update", {"data": snapshot})
            event, payload = await asyncio.wait_for(neighbor_socket.events.get(), 3)
            child_view = await http.get(f"/api/tasks/{child_id}", headers=neighbor_auth)
            assert event == "task.update" and payload == {"data": child_view.json()}
            assert child_view.json()["revision"] == versions[child_id] + version
            assert child_view.json()["data"] == {"pause_reasons": child_reasons, "durable": "preserved"}
            await owner_socket.expect_no_event()
            await neighbor_socket.expect_no_event()

        await apply("pause", ["plan", "user"], ["await", "user"], 1)
        await apply("resume", [], ["await"], 2)
        async with committed_database() as reader_db:
            terminal_row, hidden_row = await reader_db.get(Task, terminal_id), await reader_db.get(Task, hidden_id)
            assert terminal_row is not None and hidden_row is not None
            assert terminal_row.status == TaskStatus.SUCCESS and not terminal_row.paused
            assert terminal_row.revision == versions[terminal_id]
            assert hidden_row.revision == versions[hidden_id] and not hidden_row.paused


@pytest.mark.asyncio
async def test_native_scheduler_admits_a_resumed_queued_task_once_without_stealing_its_lease(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    async def connected_listener(previous: int | None = None) -> int:
        async with asyncio.timeout(8):
            while True:
                async with committed_database() as db:
                    pid = await db.scalar(text("""
                        SELECT pid FROM pg_stat_activity
                         WHERE datname=current_database() AND application_name='galaris-postgres-listen'
                           AND lower(query) LIKE 'listen%galaris_task_control%'
                           AND (CAST(:previous AS integer) IS NULL OR pid <> :previous)
                    """), {"previous": previous})
                if isinstance(pid, int):
                    return pid
                await asyncio.sleep(0.05)

    agent = await configure_agent(committed_database, unused_tcp_port)
    async with provider(unused_tcp_port) as wire:
        async with _standalone(settings.POSTGRES_DB) as naked_http:
            task_id = await submit(naked_http, agent, "A synthetic task released by its owner.")
            url = f"/api/tasks/{task_id}"
            paused = await naked_http.post(f"{url}/pause", headers=agent.headers)
            assert paused.status_code == 200 and paused.json()["paused"], paused.text

        async with scheduler() as (_, http):
            try:
                listener = await connected_listener()
                async with committed_database.begin() as writer:
                    assert await writer.scalar(text("SELECT pg_terminate_backend(:pid)"), {"pid": listener}) is True
                await connected_listener(previous=listener)
                with pytest.raises(TimeoutError):
                    await asyncio.wait_for(wire.arrived.wait(), 0.3)
                resumed = await http.post(f"{url}/resume", headers=agent.headers)
                assert resumed.status_code == 200 and not resumed.json()["paused"], resumed.text
                await arrived(wire)
                async with committed_database() as reader:
                    running = await reader.get(Task, task_id)
                    assert running is not None and running.status == TaskStatus.EXEC and running.lease_token is not None
                    lease, revision = running.lease_token, running.revision
                refused = await http.post(f"{url}/resume", headers=agent.headers)
                assert refused.status_code == 409, refused.text
                async with committed_database() as reader:
                    running = await reader.get(Task, task_id)
                    assert running is not None and running.lease_token == lease and not running.cancel_requested
                    assert not running.paused and running.revision == revision
            finally:
                wire.release.set()
            finished, _ = await outcome(committed_database, task_id, TaskStatus.SUCCESS)
            assert finished.execution_result is not None and finished.execution_result["result"] == "A synthetic answer"
            assert wire.received == ["A synthetic task released by its owner."]


async def pause_ack(factory: async_sessionmaker[AsyncSession], task_id: UUID) -> TaskAttempt:
    async with asyncio.timeout(7):
        while True:
            async with factory() as reader:
                attempt = await reader.scalar(select(TaskAttempt).where(TaskAttempt.task_id == task_id))
                assert attempt is not None and attempt.data is not None
                if attempt.data.get("pause_stop_ack") == attempt.data.get("pause_stop_request") and (
                    attempt.data.get("pause_stop_ack") is not None
                ):
                    return attempt
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize("race", ["held", "early_resume", "terminal_receipt", "lost_owner"])
async def test_native_pause_stops_the_exact_transport_and_never_resubmits_its_slot(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, race: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with slow_provider(unused_tcp_port, withhold_headers=race == "early_resume") as wire:
        async with _standalone(settings.POSTGRES_DB) as controls, controlled_scheduler(wire) as (process, http):
            task_id = await submit(http, agent, "One request with a durable native pause.")
            endpoint = f"/api/tasks/{task_id}"
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            running_call = await call_is(committed_database, task_id, "running")
            async with committed_database() as reader:
                row = await reader.get(Task, task_id)
                assert row is not None and row.lease_token is not None
                first_lease = row.lease_token

            # Use a second Axum process while the owned provider future cannot
            # poll. A 200 on the pause must acknowledge the hold, not closure.
            process.send_signal(signal.SIGSTOP)
            stopped = True
            try:
                response = await controls.post(f"{endpoint}/pause", headers=agent.headers)
                assert response.status_code == 200 and response.headers.get("X-Task-Pause-State") == "pending", response.text
                assert response.json()["paused"] and response.json()["status"] == "EXEC"
                repeated = await controls.post(f"{endpoint}/pause", headers=agent.headers)
                assert repeated.status_code == 200 and repeated.json()["revision"] == response.json()["revision"]
                if race == "held":
                    superseded = await controls.post(f"{endpoint}/recover-call", headers=agent.headers, json={
                        "run_id": str(running_call.agent_run_id), "request_id": str(uuid4()), "expected_control_version": 0,
                    })
                    assert superseded.status_code == 409, superseded.text
                    competing_archive = await controls.delete(endpoint, headers=agent.headers)
                    assert competing_archive.status_code in {409, 501}, competing_archive.text
                if race == "early_resume":
                    response = await controls.post(f"{endpoint}/resume", headers=agent.headers)
                    assert response.status_code == 200 and response.headers.get("X-Task-Pause-State") == "pending", response.text
                    assert not response.json()["paused"]
                async with committed_database() as reader:
                    row = await reader.get(Task, task_id)
                    attempt = await reader.scalar(select(TaskAttempt).where(TaskAttempt.task_id == task_id))
                    call = await reader.get(LLMCall, running_call.id)
                    assert row is not None and row.lease_token == first_lease and row.cancel_requested and row.deleted_at is None
                    assert row.paused == (race != "early_resume")
                    assert attempt is not None and attempt.id == running_call.task_attempt_id
                    assert attempt.data and "pause_stop_ack" not in attempt.data
                    assert "archive_stop_request" not in attempt.data and "call_recovery" not in attempt.data
                    assert attempt.data["pause_stop_authority"]["lease_token"] == str(first_lease)
                    original_request = attempt.data["pause_stop_request"]
                    assert call is not None and call.status == "running"
                    assert await reader.get(LLMProviderPermit, call.id) is not None
                assert not wire.closed.is_set()

                if race == "terminal_receipt":
                    # Completion gets real network bytes while the controller
                    # cannot acquire the Task. Its ledger wins without replay.
                    async with committed_database.begin() as locker:
                        await locker.scalar(select(Task.id).where(Task.id == task_id).with_for_update())
                        wire.release.set()
                        process.send_signal(signal.SIGCONT)
                        stopped = False
                        durable = await call_is(committed_database, task_id, "completed")
                        assert durable.response_text == "A verified answer" and durable.total_tokens == 12
                elif race == "lost_owner":
                    process.kill()
                    stopped = False
                    await process.wait()
                    async with committed_database.begin() as writer:
                        row = await writer.get(Task, task_id)
                        assert row is not None
                        row.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
                    refused = await controls.post(f"{endpoint}/resume", headers=agent.headers)
                    assert refused.status_code == 409, refused.text
                    async with scheduler() as (_, replacement):
                        retained = await replacement.get(endpoint, headers=agent.headers)
                        assert retained.status_code == 200 and retained.json()["paused"] and retained.json()["status"] == "EXEC"
                    async with committed_database() as reader:
                        row = await reader.get(Task, task_id)
                        attempt = await reader.get(TaskAttempt, running_call.task_attempt_id)
                        call = await reader.get(LLMCall, running_call.id)
                        assert row is not None and row.lease_token == first_lease and row.cancel_requested
                        assert attempt is not None and attempt.data and "pause_stop_ack" not in attempt.data
                        assert call is not None and call.status == "running" and call.completed_at is None
                    assert wire.prompts == ["One request with a durable native pause."]
                    return
            finally:
                if stopped:
                    process.send_signal(signal.SIGCONT)

            if race != "terminal_receipt":
                async with asyncio.timeout(7):
                    await wire.closed.wait()
            acknowledged = await pause_ack(committed_database, task_id)
            assert acknowledged.data is not None and acknowledged.data["pause_stop_ack"] == original_request
            if race != "early_resume":
                async with committed_database() as reader:
                    row = await reader.get(Task, task_id)
                    assert row is not None and row.paused and not row.cancel_requested and row.lease_token == first_lease
                    assert row.lease_expires_at is not None and row.lease_expires_at <= datetime.now(timezone.utc)
                    assert await reader.get(LLMProviderPermit, running_call.id) is None
                resumed = await controls.post(f"{endpoint}/resume", headers=agent.headers)
                assert resumed.status_code == 200 and not resumed.json()["paused"], resumed.text

            success = race == "terminal_receipt"
            settled, call = await outcome(committed_database, task_id, TaskStatus.SUCCESS if success else TaskStatus.ERROR)
            assert call.id == running_call.id and call.status == ("completed" if success else "cancelled")
            assert call.finish_reason == ("completed" if success else "task_pause")
            assert settled.execution_result and settled.execution_result["usage"]["requests"] == 1
            if success:
                assert settled.execution_result["result"] == "A verified answer" and call.total_tokens == 12
            else:
                assert "original one-call budget" in settled.execution_result["result"]
                assert call.response_text == "" and call.total_tokens == 0
            async with committed_database() as reader:
                attempt = await reader.get(TaskAttempt, acknowledged.id)
                assert attempt is not None and attempt.data and attempt.lease_token != first_lease
                # The replacement lease consumed the same receipt. An old
                # command/ACK still carries the old lease and cannot stop it.
                assert attempt.data["pause_stop_authority"]["lease_token"] == str(first_lease)
                assert attempt.data["pause_stop_ack"] == original_request
                assert await reader.get(LLMProviderPermit, call.id) is None
            assert wire.prompts == ["One request with a durable native pause."]
