from unittest.mock import AsyncMock, MagicMock
from uuid import uuid4

import pytest
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession
from core.database import get_db_session

from app.work import amendment_service, scheduler, work_service
from app.work.models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAmendment, WorkStatus


def _work(**values: object) -> Work:
    defaults: dict[str, object] = {
        "id": uuid4(),
        "revision": 1,
        "label": "Quarterly report",
        "objective": "Prepare the quarterly report.",
        "status": WorkStatus.DISPATCH,
        "paused": False,
        "ai": True,
        "cost": 0.0,
    }
    defaults.update(values)
    return Work(**defaults)


@pytest.mark.asyncio
async def test_delegated_amendment_survives_a_new_session_and_is_applied_before_synthesis(committed_database, monkeypatch):
    from app.agent import executor_service
    from app.agent.contracts import ExecutionResult
    from app.work import collab
    monkeypatch.setattr(scheduler, "wake", MagicMock())
    cancel = MagicMock()
    monkeypatch.setattr(scheduler, "cancel", cancel)
    monkeypatch.setattr(amendment_service, "_MAX_PENDING_AMENDMENTS", 2)
    monkeypatch.setattr("app.work.runner.go_next", lambda *_args, **_kwargs: None)
    async with get_db_session() as db:
        parent = _work(status=WorkStatus.EXEC, objective="<p>Budget 7200 EUR, engagements 6300 EUR.</p>")
        db.add(parent)
        await db.flush()
        children = [_work(parent_id=parent.id, source_work_id=parent.id, status=WorkStatus.EXEC,
                          data={"delegated": True}) for _ in range(2)]
        db.add_all(children)
        await db.commit()
        revision = parent.revision
        parent_id, child_ids = parent.id, [child.id for child in children]
        budget_instruction = "Le budget passe à 6800 EUR ; les engagements restent de 6300 EUR."
        command = dict(work_id=parent.id, expected_revision=revision,
            instruction=f"<p>{budget_instruction}",
            disposition="AMEND_CURRENT", reason="Same summary, revised budget", source_kind="conversation_round",
            source_id="synthetic-budget-round", idempotency_key="synthetic-budget-amendment")
        first = await amendment_service.amend_work(**command)
        repeated = await amendment_service.amend_work(**command)
        assert first.deferred and not first.interrupted and not repeated.created
        assert first.amendment.applied_at is None
        assert first.amendment.instruction == f"<p>{budget_instruction}</p>"
        assert parent.revision == revision and "6800" not in parent.objective
        assert all(child.status == WorkStatus.EXEC for child in children)
        second = {**command, "instruction": "Conserver les inscriptions ouvertes.", "idempotency_key": "second-budget-instruction"}
        second_result = await amendment_service.amend_work(**second)
        assert second_result.deferred
        # Simulate the raw, incomplete instruction written by an older worker.
        second_result.amendment.instruction = f'<p>{second["instruction"]}'
        await db.commit()
        with pytest.raises(work_service.WorkEditConflict, match="too many pending"):
            await amendment_service.amend_work(**{**second, "idempotency_key": "third-budget-instruction"})
        assert not (await amendment_service.amend_work(**command)).created
    cancel.assert_not_called()
    # A different session simulates recovery after the receiving worker has exited.
    async with get_db_session() as db:
        parent = await db.get(Work, parent_id)
        for child_id in child_ids:
            child = await db.get(Work, child_id)
            child.status, child.feedback = WorkStatus.SUCCESS, "Original reserve: 900 EUR."
        await db.commit()
        await executor_service._update_work_after_execution(parent,
            ExecutionResult(prompt="Initial work", result="Original budget", success=True), base_cost=0)
        assert parent.status == WorkStatus.DISPATCH and not parent.paused
        assert "6800" in parent.objective
        assert parent.objective.index(budget_instruction) < parent.objective.index(f'<p>{second["instruction"]}</p>')
        amendment = await db.scalar(select(WorkAmendment).where(WorkAmendment.work_id == parent_id))
        assert amendment.applied_at is not None
        assert "900 EUR" in collab.collab_context(parent)
        await collab.maybe_fan_in(parent_id)
        assert parent.objective.count(budget_instruction) == 1
        # The revised synthesis, rather than the superseded result, may now become final.
        parent.status = WorkStatus.EXEC
        await work_service.save(parent)
        await executor_service._update_work_after_execution(parent,
            ExecutionResult(prompt=parent.objective, result="6800 - 6300 = 500 EUR", success=True), base_cost=0)
        assert parent.status == WorkStatus.SUCCESS and "500 EUR" in parent.feedback
        for child_id in child_ids:
            child = await db.get(Work, child_id)
            assert child.status == WorkStatus.SUCCESS and child.feedback == "Original reserve: 900 EUR."


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_instruction", ["<unsupported>Keep the instructions</unsupported>", "<p>"])
async def test_amendment_receipt_replays_before_validation_of_legacy_html(db, legacy_instruction):
    work = _work(status=WorkStatus.CREATE)
    db.add(work)
    await db.flush()
    command = dict(work_id=work.id, instruction=legacy_instruction,
                   disposition="AMEND_QUEUED", reason=None, source_kind="agent_work",
                   source_id="synthetic", idempotency_key="legacy-receipt")
    legacy = WorkAmendment(**command)
    db.add(legacy)
    await db.flush()

    resource_check = AsyncMock(side_effect=PermissionError("No resource grant"))
    receipt = await amendment_service.amend_work(
        **command, expected_revision=work.revision, check_new_instruction=resource_check,
    )
    assert not receipt.created and receipt.deferred and receipt.amendment.id == legacy.id
    resource_check.assert_not_awaited()
    with pytest.raises(work_service.WorkEditConflict, match="Pending amendment instruction"):
        await amendment_service.apply_pending_amendments(work)
    assert legacy.applied_at is None
    new = {**command, "idempotency_key": "new-amendment", "instruction": "<p>New instruction"}
    with pytest.raises(PermissionError, match="No resource grant"):
        await amendment_service.amend_work(**new, expected_revision=work.revision, check_new_instruction=resource_check)
    oversized = {**command, "idempotency_key": "oversized", "instruction": "<ul>" + " " * 8_000 + "<li>Keep this"}
    with pytest.raises(ValueError, match="cannot exceed"):
        await amendment_service.amend_work(**oversized, expected_revision=work.revision)


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["resume", "cancel", "unsafe_checkpoint"])
async def test_deferred_instruction_respects_human_hold_and_terminal_state(db, monkeypatch, outcome):
    from app.work import collab
    from app.work.workflow import WorkEvent, transition
    monkeypatch.setattr("app.work.runner.go_next", lambda *_args, **_kwargs: None)
    parent = _work(paused=True, data={"pause_reasons": ["user", "child"]})
    db.add(parent)
    await db.flush()
    child = _work(parent_id=parent.id, status=WorkStatus.EXEC, data={"delegated": True})
    db.add(child)
    await db.commit()
    queued = await amendment_service.amend_work(work_id=parent.id, expected_revision=parent.revision,
        instruction="Use revised constraints", disposition="AMEND_CURRENT", reason=None,
        source_kind="conversation_round", source_id="held-parent", idempotency_key="held-parent-change")
    child.status, child.feedback = WorkStatus.SUCCESS, "Preserved contribution"
    await db.commit()
    await collab.maybe_fan_in(parent.id)
    assert queued.amendment.applied_at is None and parent.paused
    if outcome == "cancel":
        transition(parent, WorkEvent.CANCEL)
    else:
        work_service.release(parent, "user")
        if outcome == "unsafe_checkpoint":
            parent.data = {**parent.data, "_agent_run_checkpoint": {
                "driver_code": "hermes", "runtime_run_id": "remote-run", "status": "interrupted",
                "data": {"version": 4, "resume_safe": True, "effects": []}}}
    await work_service.save(parent)
    await collab.maybe_fan_in(parent.id)
    await db.refresh(queued.amendment)
    assert (queued.amendment.applied_at is None) is (outcome != "resume")
    assert ("Use revised constraints" in parent.objective) is (outcome == "resume")
    assert parent.status == (WorkStatus.ERROR if outcome == "cancel" else WorkStatus.DISPATCH)
    if outcome == "unsafe_checkpoint":
        assert parent.paused and parent.last_error
    assert child.status == WorkStatus.SUCCESS and child.feedback == "Preserved contribution"


@pytest.mark.asyncio
@pytest.mark.parametrize("change", [
    "checkpoint", "remote_checkpoint", "execution_started", "native_lease",
    "objective", "plan", "terminal", "forced_effort",
])
async def test_amendment_rechecks_definition_after_another_session_commits(committed_database, monkeypatch, change):
    import asyncio

    monkeypatch.setattr(scheduler, "wake", MagicMock())
    cancel = MagicMock()
    monkeypatch.setattr(scheduler, "cancel", cancel)
    safe_checkpoint = {"driver_code": "internal", "runtime_run_id": "synthetic-run",
        "status": "interrupted", "data": {"version": 4, "resume_safe": True, "effects": []}}
    native_lease = uuid4()
    async with get_db_session() as db:
        work = _work(status=WorkStatus.CREATE)
        db.add(work)
        await db.flush()
        work_id, revision = work.id, work.revision
        basis = amendment_service.amendment_basis(work)
    loaded = asyncio.Event()
    committed = asyncio.Event()
    async def amend_from_old_snapshot():
        async with get_db_session() as db:
            retained = await db.get(Work, work_id)
            assert retained is not None
            loaded.set()
            await committed.wait()
            kwargs = dict(work_id=work_id, expected_revision=revision, expected_basis=basis,
                normalize_disposition=True,
                instruction="Add the PDF.", disposition="AMEND_QUEUED", reason=None,
                source_kind="conversation_round", source_id="test-round", idempotency_key="one-amendment")
            if change == "checkpoint":
                result = await amendment_service.amend_work(**kwargs)
                assert result.created
                assert result.work.data["_agent_run_checkpoint"] == safe_checkpoint
            elif change in {"remote_checkpoint", "execution_started", "native_lease"}:
                with pytest.raises(work_service.WorkEditConflict):
                    await amendment_service.amend_work(**kwargs)
            else:
                with pytest.raises(work_service.WorkRevisionConflict):
                    await amendment_service.amend_work(**kwargs)
    async def update():
        await loaded.wait()
        async with get_db_session() as db:
            work = await db.get(Work, work_id)
            if change == "checkpoint":
                work.data = {"_agent_run_checkpoint": safe_checkpoint}
            elif change == "remote_checkpoint":
                work.data = {"_agent_run_checkpoint": {**safe_checkpoint, "driver_code": "hermes"}}
            elif change == "execution_started":
                work.lease_token = uuid4()
            elif change == "native_lease":
                work.status = WorkStatus.EXEC
                work.lease_token = native_lease
                work.lease_owner = NATIVE_TEXT_LEASE_OWNER
                work.data = {"_agent_run_checkpoint": safe_checkpoint}
            elif change == "objective":
                work.objective = "<p>Another objective</p>"
            elif change == "plan":
                work.plan = {"steps": [], "cursor": 0}
            elif change == "terminal":
                work.status = WorkStatus.SUCCESS
            else:
                work.forced_effort = "high"
        committed.set()
    async with asyncio.timeout(10), asyncio.TaskGroup() as group:
        group.create_task(amend_from_old_snapshot())
        group.create_task(update())
    async with get_db_session() as db:
        amendments = list(await db.scalars(select(WorkAmendment).where(WorkAmendment.work_id == work_id)))
        assert len(amendments) == (1 if change == "checkpoint" else 0)
        if change in {"remote_checkpoint", "execution_started", "native_lease"}:
            work = await db.get(Work, work_id)
            assert "Add the PDF." not in work.objective
            if change == "native_lease":
                assert work.status == WorkStatus.EXEC
                assert work.lease_token == native_lease
                assert work.lease_owner == NATIVE_TEXT_LEASE_OWNER
    cancel.assert_not_called()


@pytest.mark.asyncio
async def test_revision_remains_strict_without_a_known_definition(db):
    work = _work(status=WorkStatus.CREATE)
    db.add(work)
    await db.commit()
    revision = work.revision
    work.data = {"progress": "changed"}
    await db.commit()
    with pytest.raises(work_service.WorkRevisionConflict):
        await amendment_service.amend_work(work_id=work.id, expected_revision=revision,
            instruction="Add PDF", disposition="AMEND_QUEUED", reason=None,
            source_kind="http", source_id="client", idempotency_key="strict-command")


@pytest.mark.asyncio
@pytest.mark.parametrize("started", [False, True])
async def test_amendment_respects_the_existing_execution_checkpoint(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, started: bool,
) -> None:
    checkpoint = {
        "driver_code": "internal", "runtime_run_id": "run-1", "status": "running",
        "data": {"version": 1, "resume_safe": True, "effects": [{"status": "completed", "tool_name": "file_read"}]},
    }
    work = _work(
        status=WorkStatus.EXEC if started else WorkStatus.DISPATCH,
        lease_token=uuid4() if started else None,
        dispatch_result={"synthetic_route": "EXEC"},
        execution_result={"prompt": "old", "result": "partial", "success": True},
        feedback="Partial result",
        last_error="Old error",
        data={"_agent_run_checkpoint": checkpoint} if started else {},
    )
    db.add(work)
    await db.commit()
    await db.refresh(work)
    initial_revision = work.revision
    wake = MagicMock()
    monkeypatch.setattr(scheduler, "wake", wake)
    cancel = MagicMock(return_value=True)
    monkeypatch.setattr(scheduler, "cancel", cancel)
    disposition = "AMEND_CURRENT" if started else "AMEND_QUEUED"

    result = await amendment_service.amend_work(
        work_id=work.id,
        expected_revision=initial_revision,
        instruction="Also produce a PDF version.",
        disposition=disposition,
        reason="Same deliverable, new output format.",
        source_kind="conversation_round",
        source_id="round-1",
        idempotency_key="amendment-key-1",
    )

    assert result.created is True
    assert result.work.id == work.id
    assert result.work.status == (WorkStatus.DISPATCH if started else WorkStatus.CREATE)
    assert result.work.dispatch_result == ({"synthetic_route": "EXEC"} if started else None)
    assert result.interrupted is started
    if started:
        cancel.assert_called_once_with(work.id)
    else:
        cancel.assert_not_called()
    assert "Also produce a PDF version." in str(result.work.objective)
    assert result.work.revision == initial_revision + 1
    assert result.work.execution_result is None
    assert result.work.feedback is None
    assert result.work.last_error is None
    assert result.work.data is not None
    assert result.work.data.get("_agent_run_checkpoint") == (checkpoint if started else None)
    amendment = await db.scalar(
        select(WorkAmendment).where(WorkAmendment.work_id == work.id)
    )
    assert amendment is not None
    assert amendment.disposition == disposition
    assert amendment.reason == "Same deliverable, new output format."
    wake.assert_called_once_with(work.id)


@pytest.mark.asyncio
async def test_amendment_idempotency_does_not_append_twice(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    work = _work(status=WorkStatus.CREATE)
    db.add(work)
    await db.commit()
    await db.refresh(work)
    monkeypatch.setattr(scheduler, "wake", MagicMock())
    kwargs = {
        "work_id": work.id,
        "expected_revision": work.revision,
        "instruction": "Use the revised template.",
        "disposition": "AMEND_QUEUED",
        "reason": None,
        "source_kind": "conversation_round",
        "source_id": "round-2",
        "idempotency_key": "amendment-key-2",
    }

    first = await amendment_service.amend_work(**kwargs)
    second = await amendment_service.amend_work(**kwargs)

    assert first.created is True
    assert second.created is False
    assert str(second.work.objective).count("Use the revised template.") == 1
    rows = (
        await db.scalars(
            select(WorkAmendment).where(WorkAmendment.work_id == work.id)
        )
    ).all()
    assert len(rows) == 1


@pytest.mark.asyncio
async def test_materialized_plan_rejects_silent_amendment(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    work = _work(plan={"steps": [], "cursor": 0})
    db.add(work)
    await db.commit()
    await db.refresh(work)
    monkeypatch.setattr(scheduler, "wake", MagicMock())

    with pytest.raises(work_service.WorkEditConflict, match="materialized plan"):
        await amendment_service.amend_work(
            work_id=work.id,
            expected_revision=work.revision,
            instruction="Change the scope.",
            disposition="AMEND_CURRENT",
            reason=None,
            source_kind="conversation_round",
            source_id="round-3",
            idempotency_key="amendment-key-3",
        )


@pytest.mark.asyncio
async def test_user_held_amendment_revises_resume_phase(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    work = _work(
        paused=True,
        data={"pause_reasons": [work_service.PAUSE_USER]},
    )
    db.add(work)
    await db.commit()
    await db.refresh(work)
    wake = MagicMock()
    monkeypatch.setattr(scheduler, "wake", wake)

    result = await amendment_service.amend_work(
        work_id=work.id,
        expected_revision=work.revision,
        instruction="Add the legal appendix after resumption.",
        disposition="AMEND_CURRENT",
        reason=None,
        source_kind="conversation_round",
        source_id="round-4",
        idempotency_key="amendment-key-4",
    )

    assert result.work.status == WorkStatus.CREATE
    assert result.work.paused is True
    assert work_service.pause_reasons(result.work) == [work_service.PAUSE_USER]
    wake.assert_not_called()


@pytest.mark.asyncio
async def test_current_disposition_rejects_a_queued_work(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    work = _work(status=WorkStatus.CREATE)
    db.add(work)
    await db.commit()
    await db.refresh(work)
    monkeypatch.setattr(scheduler, "wake", MagicMock())

    with pytest.raises(work_service.WorkEditConflict, match="AMEND_QUEUED"):
        await amendment_service.amend_work(
            work_id=work.id,
            expected_revision=work.revision,
            instruction="Use the new template.",
            disposition="AMEND_CURRENT",
            reason=None,
            source_kind="conversation_round",
            source_id="round-5",
            idempotency_key="amendment-key-5",
        )
