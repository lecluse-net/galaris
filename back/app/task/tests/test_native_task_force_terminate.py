"""The TaskDetail emergency stop revokes the old lease before its followups."""

import asyncio
import signal
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from uuid import UUID, uuid4

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.document import Document
from app.goal.models import Goal, GoalCycle, GoalCycleStatus, GoalCycleTrigger, GoalStatus, GoalVerdict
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
@pytest.mark.parametrize("leased", [False, True])
async def test_native_force_terminate_matches_the_stale_revision_contract_without_touching_children(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, leased: bool,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    root_id, legacy_id, child_id, lease, legacy_lease, attempt_id = (uuid4() for _ in range(6))
    timestamp = datetime.now(timezone.utc)
    async with committed_database.begin() as writer:
        owner, neighbor, reader = (User(email=f"native-force-{name}@example.test", is_active=True,
            hashed_password="unused", language="fr") for name in ("owner", "neighbor", "reader"))
        title = Title(label="Synthetic emergency stop", gender="N")
        writer.add_all([owner, neighbor, reader, title])
        await writer.flush()
        for user, code in ((owner, "TASK_EDIT"), (neighbor, "TASK_EDIT"), (reader, "TASK_ACCESS")):
            await grant_privileges(writer, user.id, code)
        agent = Agent(user_id=owner.id, title_id=title.id, code="synthetic-force-owner",
            first_name="Synthetic", last_name="Operator")
        writer.add(agent)
        await writer.flush()
        root, legacy_task = (Task(id=id, label="Synthetic unresponsive worker", agent_id=agent.id,
            status=TaskStatus.EXEC, paused=True, next_attempt_at=timestamp, cost=1.25,
            lease_token=token if leased else None, lease_owner="synthetic-disconnected-worker" if leased else None,
            lease_expires_at=timestamp + timedelta(minutes=10) if leased else None,
            data={"pause_reasons": ["await", "user"], "durable": "keep"})
            for id, token in ((root_id, lease), (legacy_id, legacy_lease)))
        writer.add_all([root, legacy_task])
        await writer.flush()
        child = Task(id=child_id, parent_id=root_id, label="Synthetic child that does not inherit the stop",
            agent_id=agent.id, status=TaskStatus.DISPATCH, data={"durable": "child evidence"})
        writer.add(child)
        if leased:
            writer.add_all([
                TaskAttempt(id=attempt_id, task_id=root_id, lease_token=lease, attempt_number=1,
                    phase="EXEC", status="CLAIMED", worker_id="synthetic-disconnected-worker"),
                TaskAttempt(task_id=legacy_id, lease_token=legacy_lease, attempt_number=1,
                    phase="EXEC", status="CLAIMED", worker_id="synthetic-disconnected-worker"),
            ])
        await writer.flush()
        revision, child_revision = root.revision, child.revision

        def auth(user: User) -> dict[str, str]:
            token = create_access_token({"sub": user.email, "user_id": user.id, "auth_version": user.auth_version})
            return {"Authorization": f"Bearer {token}"}

        owner_auth, neighbor_auth, reader_auth = [auth(user) for user in (owner, neighbor, reader)]

    async with (
        _standalone(settings.POSTGRES_DB) as native,
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
    ):
        url, reference_url = (f"/api/tasks/{id}/force-terminate" for id in (root_id, legacy_id))
        stale = {"expected_revision": revision + 999}
        response = await native.post(url, headers=owner_auth, json=stale)
        reference = await legacy.post(reference_url, headers=owner_auth, json=stale)
        assert response.status_code == reference.status_code == 200, (response.text, reference.text)
        assert response.headers.get("X-Task-Force-State") == ("unconfirmed" if leased else None)
        candidate, baseline = response.json(), reference.json()
        assert candidate["status"] == "ERROR" and not candidate["paused"]
        assert candidate["revision"] == revision + (2 if leased else 1)
        for key in ("status", "revision", "paused", "data", "cost", "feedback", "last_error", "updated_by"):
            assert candidate.get(key) == baseline.get(key), key
        for headers, status in ((None, 401), (reader_auth, 403), (neighbor_auth, 404)):
            denied = await native.post(url, headers=headers, json=stale)
            reference = await legacy.post(reference_url, headers=headers, json=stale)
            assert denied.status_code == reference.status_code == status and denied.json() == reference.json()
        repeated = await native.post(url, headers=owner_auth, json=stale)
        assert repeated.status_code == 200 and repeated.json() == candidate

    async with committed_database() as reader_db:
        root, child, attempt = await reader_db.get(Task, root_id), await reader_db.get(Task, child_id), await reader_db.get(TaskAttempt, attempt_id)
        assert root is not None and child is not None
        assert root.lease_token is root.lease_owner is root.lease_expires_at is None
        assert not root.cancel_requested and root.next_attempt_at is None and root.deleted_at is None
        assert root.last_error == root.feedback == "Tâche terminée de force par un utilisateur."
        assert child.status == TaskStatus.DISPATCH and child.revision == child_revision
        if leased:
            assert attempt is not None and attempt.finished_at is not None and attempt.status == "CANCELLED" and not attempt.retryable
            assert attempt.data == {"force_terminated": True}
        else:
            assert attempt is None


@pytest.mark.asyncio
@pytest.mark.parametrize("fail_goal", [False, True])
async def test_native_force_terminate_commits_first_and_closes_the_related_goal_once(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, fail_goal: bool,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    lease, judge_lease = uuid4(), uuid4()
    async with committed_database.begin() as writer:
        goals: list[Goal] = []
        for label in ("Synthetic halted Goal", "Synthetic downstream Goal"):
            goal_id, document_id = uuid4(), uuid4()
            tracking = "<p>Synthetic tracking</p>"
            writer.add(Document(id=document_id, title=label, owner_agent_id=agent.agent, provider_code="native",
                resource_id=uuid4().hex, content=tracking, content_profile_version=1,
                content_hash=sha256(tracking.encode()).hexdigest(), size_bytes=len(tracking.encode()),
                metadata_={"goal_id": str(goal_id), "goal_document_kind": "tracking"}))
            await writer.flush()
            goal = Goal(id=goal_id, title=label, agent_id=agent.agent, tracking_document_id=document_id,
                status=GoalStatus.ERROR if not goals else GoalStatus.ACTIVE, last_error="Synthetic stale outcome",
                parent_goal_id=goals[0].id if goals else None, pause_reason="synthetic", cycle_delay_seconds=300)
            writer.add(goal)
            await writer.flush()
            goals.append(goal)
        goal_id, downstream_id = goals[0].id, goals[1].id
        parent = Task(label="Synthetic waiting parent", agent_id=agent.agent, status=TaskStatus.DISPATCH,
            paused=True, data={"pause_reasons": ["child"], "language": "en"})
        writer.add(parent)
        await writer.flush()
        root = Task(label="Synthetic visible stopped child", agent_id=agent.agent, goal_id=goal_id,
            parent_id=parent.id, status=TaskStatus.EXEC, cost=1.25, lease_token=lease, lease_owner="legacy-synthetic-worker",
            data={"retention_reasons": ["goal_judgement", "unrelated"], "delegated": True})
        writer.add(root)
        await writer.flush()
        attempt = TaskAttempt(task_id=root.id, lease_token=lease, phase="EXEC", status="CLAIMED",
            attempt_number=1, worker_id="legacy-synthetic-worker")
        cycle = GoalCycle(goal_id=goal_id, task_id=root.id, sequence=1, status=GoalCycleStatus.JUDGING,
            lease_token=judge_lease,lease_owner="legacy-synthetic-judge", task_cost=97.0, judge_cost=0.25)
        writer.add_all([attempt, cycle])
        await writer.flush()
        task_id, parent_id, attempt_id, cycle_id = root.id, parent.id, attempt.id, cycle.id
        if fail_goal:
            await writer.execute(text("""
                CREATE FUNCTION synthetic_block_forced_goal() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                    RAISE EXCEPTION 'synthetic Goal followup unavailable';
                END $$;
            """))
            await writer.execute(text("""
                CREATE TRIGGER synthetic_forced_goal_failure BEFORE UPDATE ON public.goal_cycles
                FOR EACH ROW EXECUTE FUNCTION synthetic_block_forced_goal();
            """))

    async with _standalone(settings.POSTGRES_DB) as http:
        endpoint = f"/api/tasks/{task_id}/force-terminate"
        stopped = await http.post(endpoint, headers=agent.headers, json={"expected_revision": 1234})
        assert stopped.status_code == 200 and stopped.json()["status"] == "ERROR", stopped.text
        async with committed_database.begin() as writer:
            terminal = await writer.get(Task, task_id)
            assert terminal is not None and terminal.lease_token is None and terminal.deleted_at is None
            goal_cycle = await writer.get(GoalCycle, cycle_id)
            assert goal_cycle is not None
            if fail_goal:
                assert goal_cycle.status == GoalCycleStatus.JUDGING and goal_cycle.lease_token == judge_lease
                assert terminal.data and terminal.data["retention_reasons"] == ["goal_judgement", "unrelated"]
                await writer.execute(text("DROP TRIGGER synthetic_forced_goal_failure ON public.goal_cycles"))
            waiting = await writer.get(Task, parent_id)
            # The terminal Task remains visible to its unrelated downstream
            # followup, even when the independently run Goal transaction fails.
            assert waiting is not None and not waiting.paused and waiting.data
            assert waiting.data["collab_rounds"] == 1 and str(task_id) in waiting.data["collab_context"]

        retried = await http.post(endpoint, headers=agent.headers, json={"expected_revision": 1})
        assert retried.status_code == 200, retried.text
        assert retried.json()["data"]["retention_reasons"] == ["unrelated"]
        if not fail_goal:
            assert stopped.json() == retried.json()

    async with committed_database() as reader:
        goal, cycle, attempt = await reader.get(Goal, goal_id), await reader.get(GoalCycle, cycle_id), await reader.get(TaskAttempt, attempt_id)
        assert goal is not None and cycle is not None and attempt is not None
        assert cycle.status == GoalCycleStatus.DECIDED and cycle.verdict == GoalVerdict.CONTINUE
        assert cycle.lease_token is None and cycle.task_cost == 1.25 and cycle.judge_cost == 0.25
        assert cycle.task_finished_at is not None and cycle.judge_finished_at == cycle.task_finished_at
        if not fail_goal:
            assert cycle.task_finished_at == attempt.finished_at
        assert goal.status == GoalStatus.ACTIVE and goal.last_error is None and goal.pause_reason is None
        assert goal.next_cycle_at == cycle.task_finished_at + timedelta(seconds=300)
        triggers = (await reader.scalars(select(GoalCycleTrigger).where(GoalCycleTrigger.source_cycle_id == cycle_id))).all()
        assert [trigger.goal_id for trigger in triggers] == [downstream_id]
        jobs = await reader.execute(text("SELECT payload FROM public.memory_automation_jobs WHERE kind='source_projection' "
            "AND payload->>'source_id' = :id"), {"id": str(goal_id)})
        assert jobs.scalars().all() == [{"source_kind": "goal", "source_id": str(goal_id), "action": "upsert"}]


async def closure(factory: async_sessionmaker[AsyncSession], attempt_id: UUID) -> TaskAttempt:
    async with asyncio.timeout(7):
        while True:
            async with factory() as reader:
                attempt = await reader.get(TaskAttempt, attempt_id)
                assert attempt is not None and attempt.data
                if attempt.data.get("force_stop_ack") is not None:
                    return attempt
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.parametrize("race", ["before_headers", "terminal_receipt", "replacement", "cancel_pending"])
async def test_native_force_terminate_revokes_before_transport_closure_and_fences_old_receipts(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int, race: str,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with provider(unused_tcp_port, withhold_headers=race == "before_headers") as wire:
        async with _standalone(settings.POSTGRES_DB) as controls, controlled_scheduler(wire) as (process, http):
            task_id = await submit(http, agent, "One request with a durable emergency stop.")
            endpoint = f"/api/tasks/{task_id}"
            async with asyncio.timeout(7):
                await wire.arrived.wait()
            physical = await call_is(committed_database, task_id, "running")
            assert physical.task_attempt_id is not None
            async with committed_database() as reader:
                row = await reader.get(Task, task_id)
                assert row is not None and row.lease_token is not None
                old_lease, old_revision = row.lease_token, row.revision
            process.send_signal(signal.SIGSTOP)
            stopped = True
            replacement = uuid4()
            try:
                if race == "cancel_pending":
                    pending = await controls.post(f"{endpoint}/cancel", headers=agent.headers,
                        json={"expected_revision": old_revision})
                    assert pending.status_code == 200 and pending.headers.get("X-Task-Cancel-State") == "pending"
                forced = await controls.post(f"{endpoint}/force-terminate", headers=agent.headers, json={"expected_revision": 1})
                assert forced.status_code == 200 and forced.json()["status"] == "ERROR", forced.text
                assert forced.headers.get("X-Task-Force-State") == "pending"
                async with committed_database.begin() as writer:
                    row, attempt = await writer.get(Task, task_id), await writer.get(TaskAttempt, physical.task_attempt_id)
                    assert row is not None and row.status == TaskStatus.ERROR and row.deleted_at is None
                    assert row.lease_token is row.lease_owner is row.lease_expires_at is None and not row.cancel_requested
                    assert row.last_error == ("Task cancelled by a user." if race == "cancel_pending" else "Task force-terminated by a user.")
                    assert attempt is not None and attempt.lease_token == old_lease and attempt.finished_at is not None
                    assert attempt.status == "CANCELLED" and attempt.data and attempt.data["force_terminated"] is True
                    operation = attempt.data["force_stop_request"]
                    assert attempt.data["force_stop_lease"] == str(old_lease) and "force_stop_ack" not in attempt.data
                    call = await writer.get(LLMCall, physical.id)
                    assert call is not None and call.status == "running"
                    assert await writer.get(LLMProviderPermit, call.id) is not None
                    if race == "replacement":
                        row.status = TaskStatus.EXEC
                        row.lease_token = replacement
                        row.lease_owner = "synthetic-replacement-worker"
                        row.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
                        writer.add(TaskAttempt(task_id=task_id, lease_token=replacement, attempt_number=2,
                            phase="EXEC", status="CLAIMED", worker_id="synthetic-replacement-worker"))
                    await writer.flush()
                    force_revision = row.revision
                assert not wire.closed.is_set()
                if race == "terminal_receipt":
                    async with committed_database.begin() as locker:
                        await locker.scalar(select(TaskAttempt.id).where(TaskAttempt.id == physical.task_attempt_id).with_for_update())
                        wire.release.set()
                        process.send_signal(signal.SIGCONT)
                        stopped = False
                        persisted = await call_is(committed_database, task_id, "completed")
                        assert persisted.total_tokens == 12 and persisted.response_text == "A verified answer"
            finally:
                if stopped:
                    process.send_signal(signal.SIGCONT)

            completed = race == "terminal_receipt"
            if not completed:
                async with asyncio.timeout(7):
                    await wire.closed.wait()
            ended = await closure(committed_database, physical.task_attempt_id)
            assert ended.data and ended.data["force_stop_ack"] == operation and ended.lease_token == old_lease
            assert "cancel_stop_ack" not in ended.data
            async with committed_database() as reader:
                current = await reader.get(Task, task_id)
                call = await reader.get(LLMCall, physical.id)
                assert current is not None and current.revision == force_revision
                assert call is not None and await reader.get(LLMProviderPermit, call.id) is None
                assert call.status == ("completed" if completed else "cancelled")
                assert call.finish_reason == ("completed" if completed else "task_force_terminate")
                assert call.total_tokens == (12 if completed else 0)
                if race == "replacement":
                    later = await reader.scalar(select(TaskAttempt).where(TaskAttempt.lease_token == replacement))
                    assert later is not None and later.status == "CLAIMED" and later.finished_at is None
                    assert current.lease_token == replacement and current.status == TaskStatus.EXEC
                else:
                    assert current.lease_token is None and current.status == TaskStatus.ERROR and current.execution_result is None
                assert len((await reader.scalars(select(LLMCall).where(LLMCall.task_id == task_id))).all()) == 1
            assert wire.prompts == ["One request with a durable emergency stop."]
