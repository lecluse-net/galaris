from unittest.mock import AsyncMock
from datetime import datetime, timedelta, timezone
from uuid import UUID, uuid4

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.work import scheduler, work_service
from app.work.agent_adapter import SqlAlchemyAgentWorkAdapter
from app.work.models import Work, WorkAttempt, WorkStatus


def _work(
    *, agent_id: int, label: str, paused: bool, parent_id: UUID | None = None
) -> Work:
    return Work(
        id=uuid4(),
        agent_id=agent_id,
        parent_id=parent_id,
        label=label,
        objective=label,
        status=WorkStatus.DISPATCH,
        paused=paused,
        ai=False,
        cost=0.0,
        effort="standard",
        auto_approve=False,
    )


@pytest.mark.asyncio
async def test_harness_blockers_only_report_open_root_tasks(db: AsyncSession) -> None:
    title = Title(label=f"Harness blockers {uuid4()}", gender="M")
    db.add(title)
    await db.flush()
    agent = Agent(
        title_id=title.id,
        first_name="Harness",
        last_name="Owner",
        code=f"hb-{uuid4().hex}",
        agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    paused = _work(agent_id=agent.id, label="Paused root", paused=True)
    active = _work(agent_id=agent.id, label="Active root", paused=False)
    # An attempt failure is not a terminal Work: pending retries must stay visible.
    active.last_error = "Temporary failure in name resolution"
    active.next_attempt_at = datetime.now(timezone.utc) + timedelta(minutes=5)
    active.attempt_count = 5
    paused_child = _work(
        agent_id=agent.id,
        label="Paused child",
        paused=True,
        parent_id=paused.id,
    )
    terminal = _work(agent_id=agent.id, label="Terminal", paused=False)
    terminal.status = WorkStatus.SUCCESS
    deleted = _work(agent_id=agent.id, label="Deleted root", paused=False)
    deleted.deleted_at = datetime.now(timezone.utc)
    db.add_all([paused, active, paused_child, terminal, deleted])
    await db.commit()

    blockers = await SqlAlchemyAgentWorkAdapter().harness_blockers(agent.id)

    assert [(work.id, work.label) for work in blockers.paused_work_items] == [
        (paused.id, "Paused root")
    ]
    assert blockers.active_count == 1
    assert [(work.id, work.label) for work in blockers.active_work_items] == [
        (active.id, "Active root")
    ]
    open_tasks = await SqlAlchemyAgentWorkAdapter().list_for_agent(agent.id, limit=50)
    assert {work.id for work in open_tasks} == {paused.id, active.id}


@pytest.mark.asyncio
async def test_terminate_paused_for_agent_uses_force_termination(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    title = Title(label=f"Terminate blockers {uuid4()}", gender="M")
    db.add(title)
    await db.flush()
    agent = Agent(
        title_id=title.id,
        first_name="Harness",
        last_name="Owner",
        code=f"tb-{uuid4().hex}",
        agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    paused = _work(agent_id=agent.id, label="Paused root", paused=True)
    db.add(paused)
    await db.commit()

    async def terminate(work_id: UUID, expected_revision: int | None) -> Work:
        assert work_id == paused.id
        assert expected_revision is None
        paused.status = WorkStatus.ERROR
        paused.paused = False
        await db.commit()
        return paused

    force_terminate = AsyncMock(side_effect=terminate)
    monkeypatch.setattr(work_service, "force_terminate", force_terminate)

    blockers = await SqlAlchemyAgentWorkAdapter().force_terminate_paused_for_agent(
        agent.id
    )

    force_terminate.assert_awaited_once_with(paused.id, None)
    assert blockers.paused_work_items == ()
    assert blockers.active_count == 0
    assert blockers.active_work_items == ()


@pytest.mark.asyncio
@pytest.mark.parametrize("previous_failures,still_blocks", [(6, True), (7, False)])
async def test_network_retry_budget_releases_harness_blocker_when_exhausted(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
    previous_failures: int, still_blocks: bool,
) -> None:
    title = Title(label=f"Retry blockers {uuid4()}", gender="M")
    db.add(title)
    await db.flush()
    agent = Agent(
        title_id=title.id, first_name="Retry", last_name="Owner",
        code=f"retry-{uuid4().hex}", agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    agent_id = agent.id
    work = _work(agent_id=agent_id, label="Network retry", paused=False)
    work_id, token = work.id, uuid4()
    work.lease_token = token
    work.consecutive_failures = previous_failures
    work.attempt_count = previous_failures + 1
    attempt = WorkAttempt(
        work_id=work_id, attempt_number=work.attempt_count,
        phase=WorkStatus.DISPATCH.value, worker_id="test-worker", lease_token=token,
    )
    db.add_all([work, attempt])
    await db.commit()
    monkeypatch.setattr(scheduler.runtime_settings, "WORK_NETWORK_MAX_ATTEMPTS", 8)
    monkeypatch.setattr(scheduler, "wake", lambda *args, **kwargs: None)
    monkeypatch.setattr(scheduler, "_resume_after_terminal_failure", AsyncMock())

    await scheduler._fail_claim(
        work_id, WorkStatus.DISPATCH, token,
        ConnectionError("Temporary failure in name resolution"),
    )

    db.expire_all()
    updated = await db.get(Work, work_id)
    assert updated is not None
    assert updated.lease_token is None
    assert updated.status == (WorkStatus.DISPATCH if still_blocks else WorkStatus.ERROR)
    assert (updated.next_attempt_at is not None) == still_blocks
    blockers = await SqlAlchemyAgentWorkAdapter().harness_blockers(agent_id)
    assert blockers.active_count == int(still_blocks)
    assert [item.id for item in blockers.active_work_items] == ([work_id] if still_blocks else [])
