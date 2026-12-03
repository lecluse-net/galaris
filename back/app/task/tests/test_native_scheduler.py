"""Use real PostgreSQL transactions to exercise Rust scheduler admission."""

import asyncio
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
import pytest_asyncio
from sqlalchemy import select, text

import app.agent as agent_domain
from app.llm.models import LLMCall
from app.task import native_scheduler, scheduler
from app.task.models import Task, TaskAttempt, TaskStatus
from app.task.tests.test_budget import _agents, _goal
from core.database import NativePostgresError, get_db_session
from core.params import runtime_settings


@pytest_asyncio.fixture
async def native_queue(inference_db, monkeypatch):
    assert native_scheduler.supported()
    agents = await _agents(inference_db)
    await inference_db.commit()
    for key, value in {
        "TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER": 0, "TASK_SCHEDULER_FAIRNESS_SECONDS": 0,
        "TASK_ROOT_MAX_TOKENS": 0, "TASK_ROOT_MAX_COST": 0.0, "TASK_ROOT_MAX_SECONDS": 0,
        "TASK_BUDGET_SHARE_GOAL": False,
    }.items():
        monkeypatch.setattr(runtime_settings, key, value)
    monkeypatch.setattr(scheduler, "_fast_path", type(scheduler._fast_path)())
    monkeypatch.setattr(scheduler, "_fast_path_ids", set())
    monkeypatch.setattr(agent_domain, "max_parallel_tasks_for_agent", AsyncMock(return_value=None))

    async def wrong_writer(*_args, **_kwargs):
        pytest.fail("The normal scheduler claim must run in Rust.")

    monkeypatch.setattr(scheduler, "_claim_locked_task", wrong_writer)
    native_scheduler.start()
    try:
        yield inference_db, agents
    finally:
        await native_scheduler.stop()


@pytest.mark.asyncio
@pytest.mark.parametrize("reservation", ["owner", "lineage", "goal", "cost"])
async def test_concurrent_native_claims_share_one_reservation(native_queue, monkeypatch, reservation):
    db, agents = native_queue
    root = Task(label="Synthetic consumed budget", status=TaskStatus.SUCCESS, agent_id=agents[0].id,
                deleted_at=datetime.now(timezone.utc))
    if reservation == "goal":
        goal = await _goal(db, agents[0])
        root.goal_id = goal.id
        monkeypatch.setattr(runtime_settings, "TASK_BUDGET_SHARE_GOAL", True)
    else:
        goal = None
    db.add(root)
    await db.flush()
    tasks = [
        Task(label=f"Synthetic runnable {index}", agent_id=agent.id,
             goal_id=goal.id if goal is not None else None,
             source_task_id=root.id if reservation in {"lineage", "cost"} else None)
        for index, agent in enumerate((agents[0], agents[1] if reservation == "owner" else agents[2]))
    ]
    db.add_all(tasks)
    if reservation == "owner":
        monkeypatch.setattr(runtime_settings, "TASK_SCHEDULER_MAX_CONCURRENCY_PER_USER", 1)
    else:
        db.add(LLMCall(task_id=root.id, status="completed", total_tokens=600, cost=0.1))
        if reservation == "cost":
            monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_COST", 0.6)
            monkeypatch.setattr(runtime_settings, "TASK_ROOT_RESERVE_COST", 0.3)
        else:
            monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_TOKENS", 1000)
            monkeypatch.setattr(runtime_settings, "TASK_ROOT_RESERVE_TOKENS", 300)
    await db.commit()
    ids = [task.id for task in tasks]

    claims = await asyncio.gather(*(scheduler._claim_specific(task, priority=0) for task in ids))
    [claimed] = [claim for claim in claims if claim is not None]
    winner, loser = (tasks if claimed[0] == ids[0] else tasks[::-1])
    await db.refresh(winner)
    await db.refresh(loser)
    assert winner.lease_token == claimed[4] and winner.attempt_count == 1
    assert loser.lease_token is None and loser.attempt_count == 0
    assert winner.lifecycle_timing["state"] == "processing"
    [attempt] = list(await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id.in_(ids))))
    assert attempt.task_id == winner.id and attempt.lease_token == winner.lease_token
    assert attempt.data["priority"] == 0

    # A busy advisory lock need not write a backoff. A second check after
    # both contenders settle must observe the spent/reserved budget.
    if loser.next_attempt_at is None:
        assert await scheduler._claim_specific(loser.id, priority=0) is None
        await db.refresh(loser)
    assert loser.last_error and loser.next_attempt_at > datetime.now(timezone.utc)
    assert loser.lifecycle_timing["state"] == "backoff"
    winner.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    loser.next_attempt_at = None
    await db.commit()
    assert await scheduler._claim_specific(loser.id, priority=0) is not None
    await db.refresh(loser)
    assert loser.last_error is None and loser.attempt_count == 1


@pytest.mark.asyncio
@pytest.mark.parametrize("reason", ["time", "cycle"])
async def test_native_budget_postpones_an_old_or_cyclic_lineage(native_queue, monkeypatch, reason):
    db, agents = native_queue
    root = Task(label="Synthetic root", status=TaskStatus.SUCCESS,
                created_at=datetime.now(timezone.utc) - timedelta(minutes=5))
    db.add(root)
    await db.flush()
    child = Task(label="Synthetic child", agent_id=agents[0].id, source_task_id=root.id)
    db.add(child)
    await db.flush()
    if reason == "cycle":
        root.source_task_id = child.id
        monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_TOKENS", 100_000)
    else:
        monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_SECONDS", 60)
    await db.commit()
    assert await scheduler._claim_specific(child.id, priority=0) is None
    await db.refresh(child)
    assert child.lease_token is None and child.next_attempt_at is not None
    assert child.last_error
    if reason == "cycle":
        root.source_task_id = None
    else:
        monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_SECONDS", 3_600)
    child.next_attempt_at = None
    await db.commit()
    assert await scheduler._claim_specific(child.id, priority=0) is not None
    await db.refresh(child)
    assert child.last_error is None


@pytest.mark.asyncio
async def test_native_scheduler_keeps_automatic_inference_budget_advisory_in_the_admission(native_queue, monkeypatch):
    import app.llm as llm_domain

    db, agents = native_queue
    blocked = Task(label="Synthetic automation", agent_id=agents[0].id, data={"process_run_id": "synthetic"},
                   message_group_id="synthetic-room")
    eligible = Task(label="Synthetic other agent", agent_id=agents[2].id)
    db.add_all([blocked, eligible])
    await db.commit()
    policy = AsyncMock(return_value=True)
    monkeypatch.setattr(llm_domain, "automatic_budget_blocked", policy)
    result = await scheduler._next_task(set(), set())
    assert result is not None and result[0] == eligible.id
    policy.assert_awaited_once_with(task_id=blocked.id)
    await db.refresh(blocked)
    assert blocked.attempt_count == 0 and blocked.lease_token is None


@pytest.mark.asyncio
async def test_native_scheduler_respects_the_shared_agent_slot_without_blocking_other_agents(native_queue):
    from app.task import try_lock_agent

    db, agents = native_queue
    preferred = Task(label="Synthetic active coordination", agent_id=agents[0].id, message_group_id="synthetic")
    other = Task(label="Synthetic runnable agent", agent_id=agents[2].id)
    db.add_all([preferred, other])
    await db.commit()
    async with get_db_session() as coordination_db:
        # Goal coordination uses this public lock in its own transaction.
        assert await try_lock_agent(coordination_db, agents[0].id)
        claim = await scheduler._next_task(set(), set())
        assert claim is not None and claim[0] == other.id
    await db.refresh(preferred)
    assert preferred.lease_token is None and preferred.attempt_count == 0


@pytest.mark.asyncio
async def test_native_claim_rolls_back_if_attempt_creation_fails_and_renewal_fences_owners(native_queue):
    db, agents = native_queue
    task = Task(label="Synthetic atomic claim", agent_id=agents[0].id)
    db.add(task)
    await db.commit()
    task_id, initial_revision = task.id, task.revision
    await db.execute(text("""
        CREATE FUNCTION synthetic_reject_task_attempt() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RAISE EXCEPTION 'synthetic attempt storage failure';
        END;
        $$"""))
    await db.execute(text("""
        CREATE TRIGGER synthetic_reject_task_attempt BEFORE INSERT ON task_attempts
        FOR EACH ROW EXECUTE FUNCTION synthetic_reject_task_attempt()
    """))
    await db.commit()
    with pytest.raises(NativePostgresError, match="synthetic attempt storage failure"):
        await scheduler._claim_specific(task_id, priority=0)
    await db.refresh(task)
    assert task.lease_token is None and task.attempt_count == 0 and task.revision == initial_revision
    await db.execute(text("DROP TRIGGER synthetic_reject_task_attempt ON task_attempts"))
    await db.commit()

    claimed = await scheduler._claim_specific(task_id, priority=0)
    assert claimed is not None
    token = claimed[4]
    await db.refresh(task)
    expiry, revision = task.lease_expires_at, task.revision
    assert not await scheduler._renew_lease(task_id, uuid4())
    assert await scheduler._renew_lease(task_id, token)
    await db.refresh(task)
    assert task.lease_expires_at > expiry and task.revision == revision and task.attempt_count == 1
    task.cancel_requested = True
    await db.commit()
    assert not await scheduler._renew_lease(task_id, token)
    task.cancel_requested = False
    task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    await db.commit()
    assert not await scheduler._renew_lease(task_id, token)


@pytest.mark.asyncio
async def test_native_renewal_cannot_resurrect_a_lease_that_expires_while_waiting_for_its_lock(native_queue):
    db, agents = native_queue
    token = uuid4()
    expiry = datetime.now(timezone.utc) + timedelta(seconds=4)
    task = Task(label="Synthetic lease deadline", agent_id=agents[0].id, lease_token=token, lease_expires_at=expiry)
    db.add(task)
    await db.commit()
    task_id = task.id
    renewal = None
    try:
        async with get_db_session() as locker:
            await locker.execute(select(Task.id).where(Task.id == task_id).with_for_update(key_share=True))
            renewal = asyncio.create_task(scheduler._renew_lease(task_id, token))
            async with asyncio.timeout(3):
                async with get_db_session() as observer:
                    while True:
                        await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
                        blocked = await observer.scalar(text("""
                            SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                              WHERE datname = current_database() AND application_name = 'galaris-task-scheduler'
                                AND wait_event_type = 'Lock')
                        """))
                        if blocked:
                            assert (await observer.scalar(text("SELECT clock_timestamp()"))) < expiry
                            break
                        await asyncio.sleep(.01)
            # Release without changing the row, just after its database deadline.
            await locker.execute(text("""
                SELECT pg_sleep(greatest(0, extract(epoch FROM CAST(:expiry AS timestamptz) - clock_timestamp())) + .02)
            """), {"expiry": expiry})
        assert not await asyncio.wait_for(renewal, 5)
        await db.refresh(task)
        assert task.lease_expires_at == expiry
    finally:
        if renewal is not None and not renewal.done():
            renewal.cancel()
            await asyncio.gather(renewal, return_exceptions=True)


@pytest.mark.asyncio
async def test_cancelled_native_admission_does_not_strand_its_committed_attempt(native_queue, monkeypatch):
    db, agents = native_queue
    task = Task(label="Synthetic shutdown during claim", agent_id=agents[0].id)
    db.add(task)
    await db.commit()
    task_id = task.id
    asked = asyncio.Event()
    reply = asyncio.Event()

    async def policy(_agent):
        asked.set()
        await reply.wait()
        return None

    monkeypatch.setattr(agent_domain, "max_parallel_tasks_for_agent", policy)
    pending = asyncio.create_task(scheduler._claim_specific(task_id, priority=0))
    try:
        await asyncio.wait_for(asked.wait(), 10)
        pending.cancel()
        reply.set()
        with pytest.raises(asyncio.CancelledError):
            await pending
    finally:
        reply.set()
        await asyncio.gather(pending, return_exceptions=True)
    async with get_db_session() as db:
        stored = await db.get(Task, task_id)
        attempts = list(await db.scalars(select(TaskAttempt).where(TaskAttempt.task_id == task_id)))
        assert stored.lease_token is None and stored.status == TaskStatus.CREATE
        assert len(attempts) == 1 and attempts[0].status == "CANCELLED"
        assert attempts[0].finished_at is not None and attempts[0].data["local_execution_stopped"] is True
