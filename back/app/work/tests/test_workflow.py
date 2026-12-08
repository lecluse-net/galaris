from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from pydantic import ValidationError
from sqlalchemy import delete
from sqlalchemy.ext.asyncio import AsyncSession

from app.work import work_service
from app.work.models import Work, WorkStatus
from app.work.schemas import WorkUpdate
from app.work.workflow import (
    InvalidWorkTransition,
    WorkAction,
    WorkEvent,
    scheduler_action,
    transition,
)
from app.topic import Topic


@pytest.mark.parametrize("seed", [20260906, 0, 1, 7, 42, 65537, 104729, 2147483647])
def test_generated_event_sequences_preserve_terminal_and_rejection_invariants(seed):
    """Deterministic property corpus independent of the transition table's source sets."""
    import random

    explicit_retries = {WorkEvent.RETRY, WorkEvent.RETRY_PLAN,
                        WorkEvent.RETRY_BLOCKED, WorkEvent.RETRY_BLOCKED_PLAN,
                        WorkEvent.RETRY_DELIVERY, WorkEvent.RETRY_ROUTING,
                        WorkEvent.RETRY_CLOSING_ACTION}
    random_source = random.Random(seed)
    for _ in range(100):
        work = _work(random_source.choice(list(WorkStatus)))
        work.feedback = "Previously verified result"
        work.execution_result = {"result": "Durable evidence", "success": True}
        history = []
        for _ in range(100):
            previous = work.status
            event = random_source.choice(list(WorkEvent))
            history.append((previous, event))
            try:
                transition(work, event)
            except InvalidWorkTransition:
                assert work.status == previous, (seed, history)
            else:
                if previous in {WorkStatus.SUCCESS, WorkStatus.ERROR} and event not in explicit_retries:
                    assert work.status == previous, (seed, history)
            assert work.feedback == "Previously verified result", (seed, history)
            assert work.execution_result == {"result": "Durable evidence", "success": True}, (seed, history)
            if work.status in {WorkStatus.SUCCESS, WorkStatus.ERROR}:
                assert scheduler_action(work.status) is None


def _work(status: WorkStatus = WorkStatus.CREATE) -> Work:
    return Work(
        id=uuid4(),
        revision=1,
        label="Workflow",
        status=status,
        paused=False,
        ai=False,
        cost=0.0,
    )


def test_typed_workflow_covers_execution_and_plan_paths() -> None:
    execution = _work()
    assert scheduler_action(execution.status) == WorkAction.DISPATCH
    transition(execution, WorkEvent.ROUTE_TO_EXECUTION)
    assert scheduler_action(execution.status) == WorkAction.EXECUTE
    transition(execution, WorkEvent.START_EXECUTION)
    transition(execution, WorkEvent.EXECUTION_SUCCEEDED)
    assert execution.status == WorkStatus.SUCCESS
    assert scheduler_action(execution.status) is None

    planned = _work()
    transition(planned, WorkEvent.ROUTE_TO_PLAN)
    assert scheduler_action(planned.status) == WorkAction.ADVANCE_PLAN
    transition(planned, WorkEvent.PLAN_SUCCEEDED)
    assert planned.status == WorkStatus.SUCCESS






def test_terminal_work_cannot_restart_without_explicit_retry_path() -> None:
    work = _work(WorkStatus.SUCCESS)
    with pytest.raises(InvalidWorkTransition):
        transition(work, WorkEvent.START_EXECUTION)
    with pytest.raises(InvalidWorkTransition):
        transition(work, WorkEvent.RETRY_BLOCKED)

    work.data = {"objective_blocker": "Input file unavailable"}
    transition(work, WorkEvent.RETRY_BLOCKED)
    assert work.status == WorkStatus.DISPATCH

    failed = _work(WorkStatus.ERROR)
    transition(failed, WorkEvent.RETRY)
    assert failed.status == WorkStatus.DISPATCH

    failed_plan = _work(WorkStatus.ERROR)
    transition(failed_plan, WorkEvent.RETRY_PLAN)
    assert failed_plan.status == WorkStatus.PLAN

    delivered_missing = _work(WorkStatus.SUCCESS)
    transition(delivered_missing, WorkEvent.RETRY_DELIVERY)
    assert delivered_missing.status == WorkStatus.DISPATCH

    routing_failed = _work(WorkStatus.ERROR)
    transition(routing_failed, WorkEvent.RETRY_ROUTING)
    assert routing_failed.status == WorkStatus.CREATE


@pytest.mark.parametrize("status", [WorkStatus.DISPATCH])
def test_revision_returns_unstarted_work_to_dispatcher(status: WorkStatus) -> None:
    work = _work(status)

    transition(work, WorkEvent.REVISE)

    assert work.status == WorkStatus.CREATE
    assert scheduler_action(work.status) == WorkAction.DISPATCH


def test_running_revision_interrupts_before_returning_to_dispatcher() -> None:
    work = _work(WorkStatus.EXEC)

    transition(work, WorkEvent.INTERRUPT_EXECUTION)
    transition(work, WorkEvent.REVISE)

    assert work.status == WorkStatus.CREATE


@pytest.mark.parametrize(
    "status",
    [
        WorkStatus.CREATE,
        WorkStatus.PAUSE,
        WorkStatus.DISPATCH,
        WorkStatus.EXEC,
        WorkStatus.PLAN,
    ],
)
def test_force_terminate_is_terminal_from_every_active_phase(
    status: WorkStatus,
) -> None:
    work = _work(status)

    transition(work, WorkEvent.FORCE_TERMINATE)

    assert work.status == WorkStatus.ERROR
    assert scheduler_action(work.status) is None


@pytest.mark.parametrize("status", [WorkStatus.SUCCESS, WorkStatus.ERROR])
def test_terminal_work_cannot_be_reopened_by_collaboration(status: WorkStatus) -> None:
    with pytest.raises(InvalidWorkTransition):
        transition(_work(status), WorkEvent.RESUME_COLLABORATION)


def test_collaboration_resumes_only_from_non_terminal_dispatch() -> None:
    work = _work(WorkStatus.DISPATCH)
    transition(work, WorkEvent.RESUME_COLLABORATION)
    assert work.status == WorkStatus.DISPATCH


def test_public_update_schema_rejects_engine_owned_fields() -> None:
    with pytest.raises(ValidationError):
        WorkUpdate.model_validate(
            {"expected_revision": 1, "label": "Tentative", "status": "SUCCESS"}
        )


@pytest.mark.asyncio
async def test_public_update_uses_optimistic_revision(db: AsyncSession) -> None:
    work = _work()
    db.add(work)
    await db.commit()
    await db.refresh(work)
    work_id = work.id
    initial_revision = work.revision

    updated = await work_service.update(
        work_id,
        WorkUpdate(expected_revision=initial_revision, label="Revised"),
    )
    assert updated is not None
    assert updated.label == "Revised"
    assert updated.revision == initial_revision + 1

    with pytest.raises(work_service.WorkRevisionConflict):
        await work_service.update(
            work_id,
            WorkUpdate(expected_revision=initial_revision, label="Stale write"),
        )

    await db.execute(delete(Work).where(Work.id == work_id))
    await db.commit()


@pytest.mark.asyncio
async def test_public_update_allows_only_topic_during_an_active_lease(
    db: AsyncSession,
) -> None:
    topic = Topic(title="Manual active topic")
    work = _work(WorkStatus.EXEC)
    work.lease_token = uuid4()
    work.lease_owner = "test-worker"
    work.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
    db.add_all([topic, work])
    await db.commit()
    await db.refresh(work)
    initial_revision = work.revision

    updated = await work_service.update(
        work.id,
        WorkUpdate(expected_revision=work.revision, topic_id=topic.id),
    )
    assert updated is not None
    assert updated.topic_id == topic.id
    assert updated.revision == initial_revision

    with pytest.raises(work_service.WorkEditConflict):
        await work_service.update(
            work.id,
            WorkUpdate(expected_revision=updated.revision, label="Forbidden while running"),
        )
