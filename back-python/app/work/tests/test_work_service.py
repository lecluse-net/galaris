from types import SimpleNamespace
import asyncio
from datetime import date, datetime, timedelta, timezone
from typing import Any
from unittest.mock import AsyncMock
from uuid import UUID, uuid4

import pytest
from sqlalchemy import func, select
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.contracts import WorkMessage
from app.work import work_service
from app.work.models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAttempt, WorkAttemptStatus, WorkStatus
from app.work.schemas import WorkCreate
from app.topic import Topic


def _work(**kwargs: Any) -> Work:
    defaults: dict[str, Any] = {
        "id": uuid4(),
        "label": "Work",
        "objective": "Objective",
        "status": WorkStatus.CREATE,
        "paused": False,
        "ai": False,
        "cost": 0.0,
        "effort": "standard",
        "auto_approve": False,
        "parent_id": None,
    }
    defaults.update(kwargs)
    return Work(**defaults)


@pytest.mark.asyncio
async def test_active_agent_ids_are_scoped_and_ignore_paused_and_finished_work(db: AsyncSession) -> None:
    from app.agent.models import Agent, Title

    title = Title(label=f"Activity {uuid4()}", gender="X")
    db.add(title)
    await db.flush()
    agents = [
        Agent(title_id=title.id, code=f"activity-{uuid4()}", first_name="Synthetic", last_name=name, agent_driver="internal")
        for name in ("Active", "Paused", "Other")
    ]
    db.add_all(agents)
    await db.flush()
    active, paused, other = (agent.id for agent in agents)
    main = _work(agent_id=active, status=WorkStatus.EXEC)
    second = _work(agent_id=active, status=WorkStatus.PLAN)
    db.add_all([
        main, second,
        _work(agent_id=paused, status=WorkStatus.DISPATCH, paused=True),
        _work(agent_id=paused, status=WorkStatus.EXEC, cancel_requested=True),
        _work(agent_id=other, status=WorkStatus.EXEC),
    ])
    await db.flush()
    assert await work_service.active_agent_ids([active, paused]) == [active]
    assert await work_service.active_agent_ids([]) == []
    main.status = WorkStatus.SUCCESS
    await db.flush()
    assert await work_service.active_agent_ids([active, paused]) == [active]
    second.status = WorkStatus.ERROR
    await db.flush()
    assert await work_service.active_agent_ids([active, paused]) == []


async def _published_native_plan(db: AsyncSession) -> tuple[Work, Work, dict[str, str]]:
    root = _work(
        status=WorkStatus.PLAN, paused=True, lease_owner=NATIVE_TEXT_LEASE_OWNER, attempt_count=1,
        plan={"cursor": 0, "steps": [{"label": "Synthetic leaf", "objective": "<p>Prepare text.</p>"}]},
        data={"pause_reasons": ["native_plan_review"]},
    )
    leaf = _work(
        parent_id=root.id, status=WorkStatus.DISPATCH, paused=True, lease_owner=NATIVE_TEXT_LEASE_OWNER,
        data={"pause_reasons": ["plan"], "plan_step": 0},
    )
    attempt_id, lease, run, inference = uuid4(), uuid4(), uuid4(), uuid4()
    evidence = {
        "work_id": str(root.id), "attempt_id": str(attempt_id), "lease_token": str(lease),
        "run_id": str(run), "inference_id": str(inference),
    }
    db.add(root)
    await db.flush()
    db.add_all([leaf, WorkAttempt(
        id=attempt_id, work_id=root.id, attempt_number=1, phase="PLAN",
        status=WorkAttemptStatus.SUCCESS.value, worker_id=NATIVE_TEXT_LEASE_OWNER,
        lease_token=lease, finished_at=datetime.now(timezone.utc),
        data={
            "agent_run": {"work_step": "planning", "request_run_id": str(run), "planning_inference_id": str(inference)},
            "native_plan_publication": {
                "schema_version": "galaris.native-task-plan-publication/v1",
                "evidence": evidence, "children": [str(leaf.id)],
            },
        },
    )])
    await db.flush()
    return root, leaf, evidence


@pytest.mark.asyncio
@pytest.mark.parametrize("target", [
    "root", "held_leaf", "active_leaf", "unlisted_leaf", "standalone", "unsealed_graph",
])
async def test_force_termination_uses_native_plan_publication_to_preserve_owner(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, target: str,
) -> None:
    root, leaf, evidence = await _published_native_plan(db)
    work = root if target == "root" else leaf
    active_attempt = None
    if target == "active_leaf":
        lease = uuid4()
        identity = {"native_plan_parent": {**evidence, "parent_revision": root.revision}}
        work.status = WorkStatus.EXEC
        work.paused = False
        work.lease_token = lease
        work.lease_expires_at = datetime.now(timezone.utc) + timedelta(minutes=5)
        work.attempt_count = 1
        work.data = {"plan_step": 0, "_agent_run_identity": identity}
        active_attempt = WorkAttempt(
            work_id=work.id, attempt_number=1, phase="DISPATCH", worker_id=NATIVE_TEXT_LEASE_OWNER,
            lease_token=lease, data={"agent_run": identity},
        )
        db.add(active_attempt)
    elif target == "unlisted_leaf":
        # A caller-controlled index cannot establish membership in the sealed plan.
        work = _work(
            parent_id=root.id, status=WorkStatus.DISPATCH, paused=True,
            lease_owner=NATIVE_TEXT_LEASE_OWNER, data={"pause_reasons": ["plan"], "plan_step": 0},
        )
        db.add(work)
    elif target == "standalone":
        work = _work(status=WorkStatus.EXEC, lease_owner=NATIVE_TEXT_LEASE_OWNER, lease_token=uuid4())
        db.add(work)
    elif target == "unsealed_graph":
        work = _work(
            status=WorkStatus.PLAN, plan=root.plan, lease_owner=NATIVE_TEXT_LEASE_OWNER,
            data={"native_plan_publication": {"evidence": evidence}},
        )
        db.add(work)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    kept_owner = NATIVE_TEXT_LEASE_OWNER if target in {"root", "held_leaf", "active_leaf"} else None
    for _ in range(2):
        stopped = await work_service.force_terminate(work.id, notify_terminal=False)
        assert stopped is not None and stopped.status == WorkStatus.ERROR
        assert stopped.lease_token is None and stopped.lease_expires_at is None
        assert stopped.lease_owner == kept_owner
    if active_attempt is not None:
        await db.refresh(active_attempt)
        assert active_attempt.status == WorkAttemptStatus.CANCELLED.value
        assert active_attempt.finished_at is not None
    if kept_owner is not None:
        with pytest.raises(work_service.WorkEditConflict):
            await work_service.retry(work.id, work.revision)


@pytest.mark.asyncio
@pytest.mark.parametrize(("scenario", "keep_owner"), [
    ("automatic", True),
    ("forced", True),
    ("expired_lease", True),
    ("reconciled_expiry", True),
    ("cancel_pending", True),
    ("lookalike_marker", False),
    ("invalid_identity", False),
    ("wrong_lease", False),
    ("wrong_worker", False),
    ("stale_attempt", False),
    ("legacy", False),
])
async def test_force_termination_preserves_unpublished_native_plan_ownership(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, scenario: str, keep_owner: bool,
) -> None:
    now = datetime.now(timezone.utc)
    closed = scenario == "reconciled_expiry"
    was_terminal = closed or scenario == "cancel_pending"
    lease, attempt_id = uuid4(), uuid4()
    work_lease = uuid4() if scenario == "wrong_lease" else lease
    work = _work(
        status=WorkStatus.ERROR if was_terminal else WorkStatus.PLAN,
        lease_owner="python-worker" if scenario == "legacy" else NATIVE_TEXT_LEASE_OWNER,
        lease_token=None if closed else work_lease,
        lease_expires_at=None if closed else now + timedelta(
            minutes=-5 if scenario == "expired_lease" else 5
        ),
        attempt_count=2, cancel_requested=scenario == "cancel_pending",
        last_error="Original diagnostic" if was_terminal else None,
        feedback="Original feedback" if was_terminal else None,
        forced_route="PLAN" if scenario == "forced" else None,
    )
    identity = {
        "schema_version": "galaris.agent-run-identity/v1",
        "work_id": str(work.id), "attempt_id": str(attempt_id), "work_step": "planning",
        "driver_code": "internal", "request_run_id": str(uuid4()),
        "planning_inference_id": "invalid" if scenario == "invalid_identity" else str(uuid4()),
    }
    work.data = {} if closed else {"_agent_run_identity": identity}
    marker = "true" if scenario == "lookalike_marker" else True
    attempt = WorkAttempt(
        id=attempt_id, work_id=work.id, attempt_number=2, phase="PLAN",
        worker_id="python-worker" if scenario in {"legacy", "wrong_worker"} else NATIVE_TEXT_LEASE_OWNER,
        lease_token=lease, finished_at=now if closed else None,
        status=WorkAttemptStatus.ERROR.value if closed else WorkAttemptStatus.CLAIMED.value,
        data={"native_plan_workflow": marker, "agent_run": identity},
    )
    if scenario == "forced":
        attempt.data = {**(attempt.data or {}), "native_plan_forced": True}
    db.add(work)
    await db.flush()
    db.add(attempt)
    if scenario == "stale_attempt":
        db.add(WorkAttempt(
            work_id=work.id, attempt_number=3, phase="PLAN", worker_id="python-worker",
            lease_token=uuid4(), status=WorkAttemptStatus.ERROR.value, finished_at=now,
        ))
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    for _ in range(2):
        stopped = await work_service.force_terminate(work.id, notify_terminal=False)
        assert stopped is not None and stopped.status == WorkStatus.ERROR
        assert stopped.plan is None and stopped.lease_token is None and stopped.lease_expires_at is None
        assert stopped.lease_owner == (NATIVE_TEXT_LEASE_OWNER if keep_owner else None)
        if was_terminal:
            assert stopped.last_error == "Original diagnostic"
            assert stopped.feedback == "Original feedback"
        else:
            assert stopped.last_error and stopped.feedback == stopped.last_error

    await db.refresh(attempt)
    if scenario == "wrong_lease":
        assert attempt.status == WorkAttemptStatus.CLAIMED.value and attempt.finished_at is None
    elif closed:
        assert attempt.status == WorkAttemptStatus.ERROR.value and attempt.finished_at == now
    else:
        assert attempt.status == WorkAttemptStatus.CANCELLED.value and attempt.finished_at is not None
        assert attempt.data and attempt.data["force_terminated"] is True
    if keep_owner:
        with pytest.raises(work_service.WorkEditConflict):
            await work_service.retry(work.id, work.revision)
        await db.refresh(work)
        assert work.status == WorkStatus.ERROR and work.attempt_count == 2
    elif scenario == "legacy":
        retried = await work_service.retry(work.id, work.revision)
        assert retried is not None and retried.status == WorkStatus.PLAN


@pytest.mark.asyncio
async def test_python_cannot_add_linked_work_or_replace_a_sealed_native_plan(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.work import replacement

    root, leaf, _ = await _published_native_plan(db)
    standalone = _work(lease_owner=NATIVE_TEXT_LEASE_OWNER)
    db.add(standalone)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    with pytest.raises(work_service.WorkEditConflict):
        await work_service.create(WorkCreate(label="Synthetic child", objective="Continue", parent_id=root.id))
    with pytest.raises(work_service.WorkEditConflict):
        await work_service.create(WorkCreate(label="Synthetic continuation", objective="Continue", source_work_id=leaf.id))
    with pytest.raises(work_service.WorkEditConflict):
        await replacement.prepare_replacement(
            _work(), predecessor_id=root.id, expected_revision=root.revision,
            action_key="synthetic-native-replacement", coordinate_descendants=True,
        )

    await db.refresh(root)
    assert root.status == WorkStatus.PLAN and root.paused
    linked_ids = await db.scalars(
        select(Work.id).where((Work.parent_id == root.id) | (Work.source_work_id.in_([root.id, leaf.id])))
    )
    assert linked_ids.all() == [leaf.id]
    compatible = await work_service.create(
        WorkCreate(label="Synthetic unsealed child", objective="Continue", parent_id=standalone.id),
    )
    assert compatible.parent_id == standalone.id and compatible.status == WorkStatus.CREATE


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["revision", "goal", "notification", "lifecycle", "timeout"])
async def test_force_termination_survives_stale_views_and_failed_followups(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, failure: str,
) -> None:
    from app import agent as agent_domain
    from app.goal import facade as goal_facade
    from app.work import scheduler

    token = uuid4()
    work = _work(status=WorkStatus.EXEC, lease_token=token, lease_owner="stuck-worker",
        paused=True, next_attempt_at=datetime.now(timezone.utc),
        data={"pause_reasons": [work_service.PAUSE_USER]})
    attempt = WorkAttempt(work=work, attempt_number=1, phase="EXEC",
        worker_id="stuck-worker", lease_token=token)
    db.add_all([work, attempt])
    await db.commit()
    work_id, attempt_id, revision = work.id, attempt.id, work.revision
    monkeypatch.setattr(scheduler, "cancel", lambda _: True)
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(agent_domain, "handle_terminal_work", AsyncMock())
    if failure == "goal":
        monkeypatch.setattr(goal_facade, "lock_cycle_for_forced_work",
            AsyncMock(side_effect=RuntimeError("Synthetic unavailable Goal")))
    elif failure == "notification":
        monkeypatch.setattr(work_service.websocket, "emit",
            AsyncMock(side_effect=RuntimeError("Synthetic unavailable websocket")))
    elif failure in {"lifecycle", "timeout"}:
        async def broken_lifecycle(_work):
            # A failing followup must never roll back the durable stop.
            work.feedback = "Synthetic uncommitted followup"
            await db.flush()
            if failure == "timeout":
                await asyncio.Future()
            raise RuntimeError("Synthetic unavailable lifecycle")
        monkeypatch.setattr(agent_domain, "handle_terminal_work", broken_lifecycle)
        monkeypatch.setattr(work_service, "_FORCE_TERMINATE_FOLLOWUP_TIMEOUT", 0.05, raising=False)

    result = await work_service.force_terminate(work_id, revision - 1 if failure == "revision" else revision)

    assert result is not None and result.status == WorkStatus.ERROR
    await db.refresh(work)
    await db.refresh(attempt)
    assert work.status == WorkStatus.ERROR and not work.paused
    assert work.lease_token is None and work.lease_owner is None
    assert work.lease_expires_at is None and not work.cancel_requested
    assert work.next_attempt_at is None
    assert work.feedback == work.last_error
    assert attempt.status == WorkAttemptStatus.CANCELLED.value
    assert attempt.finished_at is not None and not attempt.retryable
    assert attempt.data["force_terminated"] is True
    repeated = await work_service.force_terminate(work_id, revision)
    assert repeated is not None and repeated.revision == result.revision


@pytest.mark.asyncio
@pytest.mark.parametrize("failed_phase", [WorkStatus.PLAN, WorkStatus.DISPATCH])
async def test_retry_resumes_failed_phase_before_any_plan_is_saved(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, failed_phase: WorkStatus,
) -> None:
    work = _work(status=WorkStatus.ERROR, ai=True, last_error="Synthetic failure",
                 attempt_count=2, consecutive_failures=1)
    routed = WorkAttempt(work=work, attempt_number=1, phase=WorkStatus.CREATE.value,
                         status=WorkAttemptStatus.SUCCESS.value, worker_id="synthetic",
                         lease_token=uuid4())
    failed = WorkAttempt(work=work, attempt_number=2, phase=failed_phase.value,
                         status=WorkAttemptStatus.ERROR.value, worker_id="synthetic",
                         lease_token=uuid4(), error="Synthetic failure")
    db.add_all([work, routed, failed])
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    retried = await work_service.retry(work.id, work.revision)

    assert retried is not None
    assert retried.status == failed_phase and retried.plan is None
    assert retried.last_error is None and retried.consecutive_failures == 0
    await db.refresh(failed)
    assert failed.status == WorkAttemptStatus.ERROR.value and failed.error == "Synthetic failure"


@pytest.mark.asyncio
async def test_retry_uses_delivery_only_recovery_for_failed_plan(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    child_id = uuid4()
    root = _work(
        status=WorkStatus.ERROR,
        plan={"steps": [{"label": "Deliver", "tools": ["messenger_room_send_file"]}], "cursor": 0},
        data={
            "delivery_recovery": {
                "status": "ready",
                "child_work_id": str(child_id),
                "filename": "final/report.html",
                "destination": "room-1",
                "tool": "messenger_room_send_file",
            }
        },
        execution_result={"prompt": "", "result": "failed", "success": False},
    )
    child = _work(
        id=child_id,
        parent_id=root.id,
        status=WorkStatus.ERROR,
        data={
            "plan_tools": ["file_write", "messenger_room_send_file"],
            "plan_context": "Create and deliver the report.",
            "_agent_run_checkpoint": {"status": "failed"},
        },
        execution_result={"prompt": "", "result": "budget", "success": False},
    )
    db.add_all([root, child])
    await db.commit()
    await db.refresh(root)
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    retried = await work_service.retry(root.id, root.revision)

    assert retried is not None
    assert retried.status == WorkStatus.PLAN
    assert retried.paused is True
    assert retried.execution_result is None
    assert retried.data is not None
    assert retried.data["delivery_recovery"]["status"] == "running"
    await db.refresh(child)
    assert child.status == WorkStatus.DISPATCH
    assert child.paused is False
    assert child.execution_result is None
    assert child.data is not None
    assert child.data["plan_tools"] == ["messenger_room_send_file"]
    assert child.data["delivery_policy"] == "required"
    assert child.data["_agent_run_checkpoint"] == {"status": "failed"}
    assert "Do not recreate" in child.data["plan_context"]


@pytest.mark.asyncio
@pytest.mark.parametrize("blocked", [False, True])
async def test_retry_nested_finished_plan_reopens_unfinished_leaf_without_replaying_success(db, monkeypatch, blocked):
    from app.agent import planner_service

    status = WorkStatus.SUCCESS if blocked else WorkStatus.ERROR
    marker = {"objective_blocker": "Input file unavailable"} if blocked else {}
    root = _work(status=status, data=marker, plan={"steps": [{}, {}], "cursor": 2})
    done = _work(parent_id=root.id, status=WorkStatus.SUCCESS, data={"plan_step": 0},
                 execution_result={"prompt": "", "result": "Saved", "success": True})
    group = _work(parent_id=root.id, status=status, data={"plan_step": 1, **marker},
                  plan={"steps": [{}], "cursor": 1})
    leaf = _work(parent_id=group.id, status=status, data={"plan_step": 0, **marker},
                 last_error=None if blocked else "ReasoningDegenerationError: synthetic repeated reasoning",
                 feedback="Please supply the input file" if blocked else "Previous failure")
    db.add_all([root, done, group, leaf])
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    monkeypatch.setattr(planner_service, "go_next", lambda *_: None)
    monkeypatch.setattr(planner_service, "_synthesize", AsyncMock(return_value=("Synthetic failure", 0.0)))

    await work_service.retry(root.id, root.revision)
    await planner_service.advance(root)
    await planner_service.advance(group)

    assert done.status == WorkStatus.SUCCESS
    assert done.get_execution_result().result == "Saved"
    assert root.plan["cursor"] == 1
    assert group.plan["cursor"] == 0
    assert leaf.status == WorkStatus.DISPATCH and not leaf.paused
    assert leaf.last_error is None
    if blocked:
        assert all("objective_blocker" not in (work.data or {}) for work in (root, group, leaf))
    else:
        assert leaf.data["reasoning_recovery_requested"] is True


@pytest.mark.asyncio
async def test_retry_plan_keeps_unmaterialized_work_and_completed_group_reports(db, monkeypatch):
    root = _work(status=WorkStatus.ERROR, plan={"steps": [{}, {}], "cursor": 2})
    done_group = _work(parent_id=root.id, status=WorkStatus.SUCCESS, data={"plan_step": 0},
                       plan={"steps": [{"run_after_failure": True}], "cursor": 1})
    done_report = _work(parent_id=done_group.id, status=WorkStatus.SUCCESS, data={"plan_step": 0},
                        execution_result={"prompt": "", "result": "Saved report", "success": True})
    db.add_all([root, done_group, done_report])
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    await work_service.retry(root.id, root.revision)

    assert root.plan["cursor"] == 1  # A missing child is unfinished work.
    assert done_group.status == WorkStatus.SUCCESS
    assert done_report.status == WorkStatus.SUCCESS and not done_report.paused
    assert done_report.get_execution_result().result == "Saved report"


@pytest.mark.asyncio
@pytest.mark.parametrize("failure", ["UnsafeCheckpointError", "ReasoningDegenerationError"])
async def test_retry_preserves_uncertain_effects_and_durable_working_set(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    failure: str,
) -> None:
    work = _work(
        status=WorkStatus.ERROR,
        data={
            "working_set": {
                "version": 1,
                "resources": [
                    {
                        "resource_type": "memory_document",
                        "role": "primary_working_document",
                        "reference": "document://existing",
                        "state": "active",
                    }
                ],
            },
            "_agent_run_checkpoint": {
                "driver_code": "internal",
                "runtime_run_id": "synthetic-internal-run",
                "status": "running",
                "data": {
                    "version": 5,
                    "resume_safe": False,
                    "effects": [{"tool_name": "file_create", "status": "started"}],
                },
            },
        },
        execution_result={"prompt": "old", "result": "failed", "success": False},
        feedback="Previous failure",
        last_error=failure,
        attempt_count=7,
    )
    db.add(work)
    await db.commit()
    await db.refresh(work)
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    retried = await work_service.retry(work.id, work.revision)

    assert retried is not None
    assert retried.status == WorkStatus.DISPATCH
    assert retried.execution_result is None
    assert retried.feedback is None
    assert retried.last_error is None
    assert retried.attempt_count == 7
    assert retried.data is not None
    assert bool(retried.data.get("reasoning_recovery_requested")) is (failure == "ReasoningDegenerationError")
    assert retried.data["_agent_run_checkpoint"]["data"]["effects"] == [
        {"tool_name": "file_create", "status": "started"}
    ]
    assert retried.data["_agent_run_checkpoint"]["result"] is None
    assert retried.data["working_set"]["resources"][0]["reference"] == (
        "document://existing"
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("planned", [False, True])
@pytest.mark.parametrize("status", ["completed", "failed", "outcome_unknown", "cancelled", "running", "waiting_for_authorization"])
async def test_retry_starts_fresh_managed_operation_on_same_work_and_keeps_evidence(db, monkeypatch, planned, status):
    from copy import deepcopy

    checkpoint = {"request_run_id": str(uuid4()), "driver_code": "openai_messages", "runtime_run_id": "a" * 64,
        "status": status, "data": {"version": 1, "run_context": "synthetic-authority"}}
    failed = _work(status=WorkStatus.ERROR, data={"_agent_run_checkpoint": checkpoint},
        execution_result={"prompt": "", "result": "Original runtime failure", "success": False},
        last_error="Original runtime failure", attempt_count=1)
    root = _work(status=WorkStatus.ERROR, plan={"steps": [{}], "cursor": 1}) if planned else failed
    if planned:
        failed.parent_id = root.id
        failed.data = {**failed.data, "plan_step": 0}
        db.add(root)
    db.add(failed)
    await db.commit()
    failed_id, root_id, revision = failed.id, root.id, root.revision
    saved_checkpoint = deepcopy(checkpoint)
    original_parameters = (failed.label, failed.objective, failed.agent_id, failed.effort,
                           failed.forced_route, failed.forced_effort)
    emit = AsyncMock()
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    await work_service.retry(root_id, revision)

    await db.refresh(failed)
    await db.refresh(root)
    assert failed.id == failed_id
    assert failed.status == WorkStatus.DISPATCH
    assert failed.last_error is None and failed.execution_result is None
    assert failed.data['_agent_run_retry_checkpoint'] == saved_checkpoint
    assert '_agent_run_checkpoint' not in failed.data
    assert '_agent_run_identity' not in failed.data
    assert failed.attempt_count == 1
    assert (failed.label, failed.objective, failed.agent_id, failed.effort,
            failed.forced_route, failed.forced_effort) == original_parameters


@pytest.mark.asyncio
@pytest.mark.parametrize("planned", [False, True])
@pytest.mark.parametrize("driver", ["internal", "hermes", "openai_messages"])
async def test_retry_preserves_driver_recovery_and_remote_effect_receipts(db, monkeypatch, planned, driver):
    from copy import deepcopy
    from app.agent import has_resumable_run_checkpoint

    remote = driver != "internal"
    payload = {
        "internal": {"version": 5, "resume_safe": True,
                     "effects": [{"status": "completed", "tool_name": "file_create"}],
                     "message_history": []},
        "hermes": {"execution_strategy": "direct", "cancellation_target": {"url": "http://example.test"}},
        "openai_messages": {"version": 1, "run_context": "synthetic-encrypted-authority",
                            "cursor": {"messages": 2, "text": 8}},
    }[driver]
    checkpoint = {
        "schema_version": 1, "driver_code": driver, "runtime_run_id": "a" * 64,
        "status": "waiting_for_authorization" if remote else "failed", "data": payload,
        "result": {"prompt": "<p>Synthetic objective</p>", "result": "Recorded tool receipt",
                   "success": False, "tools_used": ["file_create"]},
    }
    original = deepcopy(checkpoint)
    failed = _work(status=WorkStatus.ERROR, data={"_agent_run_checkpoint": checkpoint},
                   execution_result={"prompt": "", "result": "Previous failure", "success": False})
    if planned:
        root = _work(status=WorkStatus.ERROR, plan={"steps": [{}], "cursor": 1})
        failed.parent_id = root.id
        failed.data = {**failed.data, "plan_step": 0}
        db.add(root)
    else:
        root = failed
    db.add(failed)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    await work_service.retry(root.id, root.revision)
    await db.refresh(failed)

    if driver == "openai_messages":
        assert failed.data["_agent_run_retry_checkpoint"] == original
        assert "_agent_run_checkpoint" not in failed.data
        assert not has_resumable_run_checkpoint(failed)
        assert failed.execution_result is None
        return
    saved = failed.data["_agent_run_checkpoint"]
    assert has_resumable_run_checkpoint(failed)
    assert saved["runtime_run_id"] == original["runtime_run_id"]
    assert saved["data"] == original["data"]
    if remote:
        assert saved == original  # The remote actor and its effect evidence remain authoritative.
    else:
        assert saved["result"] is None and saved["status"] == "interrupted"
    assert failed.execution_result is None


@pytest.mark.asyncio
async def test_create_inherits_parent_topic_immediately(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    topic = Topic(title=f"Inherited topic {uuid4()}")
    db.add(topic)
    await db.flush()
    parent = _work(topic_id=topic.id)
    db.add(parent)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    child = await work_service.create(
        WorkCreate(label="Child", objective="Continue", parent_id=parent.id)
    )

    assert child.topic_id == topic.id


@pytest.mark.asyncio
async def test_create_inherits_parent_contact_without_waiting_for_topic(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    from app.agent.models import Agent, Title
    from app.memory import MessengerContactObservation, observe_messenger_contact

    title = Title(label=f"Contact lineage {uuid4()}", gender="X")
    db.add(title)
    await db.flush()
    agent = Agent(
        title_id=title.id,
        first_name="Lineage",
        last_name="Agent",
        code=f"lineage-{uuid4()}",
        agent_driver="internal",
    )
    db.add(agent)
    await db.flush()
    contact_id = await observe_messenger_contact(
        MessengerContactObservation(
            owner_agent_id=agent.id,
            messaging_id="telegram",
            user_id="human-42",
            display_name="Nicolas",
        )
    )
    parent = _work(agent_id=agent.id, contact_memory_item_id=contact_id)
    db.add(parent)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    child = await work_service.create(
        WorkCreate(label="Child", objective="Continue", parent_id=parent.id)
    )

    assert child.topic_id is None
    assert child.contact_memory_item_id == contact_id


@pytest.mark.asyncio
async def test_create_persists_and_inherits_reasoning_effort_override(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    parent = _work(reasoning_effort_override="xhigh")
    db.add(parent)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    child = await work_service.create(
        WorkCreate(label="Child", objective="Continue", parent_id=parent.id)
    )
    await db.refresh(child)

    assert child.reasoning_effort_override == "xhigh"


@pytest.mark.asyncio
@pytest.mark.parametrize("link", ["parent_id", "source_work_id"])
async def test_calendar_children_keep_background_origin_and_content(db, monkeypatch, link):
    trigger = str(uuid4())
    parent = _work(data={"calendar_trigger_id": trigger})
    db.add(parent)
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    child = await work_service.create(WorkCreate(label="Synthetic calendar contribution", objective="Continue",
        data={"synthetic_preserved": "kept"}, **{link: parent.id}))
    grandchild = await work_service.create(WorkCreate(label="Synthetic next contribution", objective="Continue", parent_id=child.id))
    assert child.data["calendar_trigger_id"] == grandchild.data["calendar_trigger_id"] == trigger
    assert child.data["synthetic_preserved"] == "kept"


@pytest.mark.asyncio
async def test_created_work_keeps_user_language_for_background_execution(db, monkeypatch):
    from core.user import user_service
    from core.user.models import User

    user = User(email=f"language-{uuid4().hex}@example.test", hashed_password="unused", language="zh")
    db.add(user)
    await db.flush()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
    user_service.set_current_user(user)
    try:
        work = await work_service.create(WorkCreate(
            label="Report", objective="Write a report.", data={"language": "en"},
        ))
    finally:
        user_service.set_current_user(None)
    await db.refresh(work)

    assert work.data["language"] == "zh"


@pytest.mark.asyncio
async def test_create_serializes_work_message_uuids(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    message_id = uuid4()
    sender_id = uuid4()
    recipient_id = uuid4()
    room_id = uuid4()
    file_id = uuid4()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    work = await work_service.create(
        WorkCreate(
            label="Conversation follow-up",
            objective="Recover archived messages.",
            messages=[
                WorkMessage(
                    messenger_message_id=message_id,
                    sender_id=sender_id,
                    recipient_id=recipient_id,
                    room_id=room_id,
                    file_ids=[file_id],
                    text="Recover the archive.",
                )
            ],
        )
    )

    assert work.messages is not None
    assert work.messages[0].messenger_message_id == message_id
    assert work.messages[0].sender_id == sender_id
    assert work.messages[0].recipient_id == recipient_id
    assert work.messages[0].room_id == room_id
    assert work.messages[0].file_ids == [file_id]


@pytest.mark.asyncio
async def test_explicit_delete_releases_stale_retention(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = _work(status=WorkStatus.SUCCESS)
    work_service.retain(work, "goal_judgement")
    db = SimpleNamespace(commit=AsyncMock())
    force_terminate = AsyncMock(return_value=work)
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=work))
    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(work_service, "force_terminate", force_terminate)
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    deleted = await work_service.delete(work.id)

    assert deleted is True
    assert work.deleted_at is not None
    assert work_service.retention_reasons(work) == []
    force_terminate.assert_awaited_once_with(
        work.id,
        None,
        notify_terminal=False,
    )
    db.commit.assert_awaited_once()


@pytest.mark.asyncio
async def test_active_work_is_force_terminated_before_soft_delete(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from app.work import scheduler

    lease_token = uuid4()
    work = _work(
        status=WorkStatus.EXEC,
        lease_token=lease_token,
        lease_owner="worker-1",
    )
    attempt = WorkAttempt(
        work=work,
        attempt_number=1,
        phase=WorkStatus.EXEC.value,
        status=WorkAttemptStatus.CLAIMED.value,
        worker_id="worker-1",
        lease_token=lease_token,
    )
    db.add_all([work, attempt])
    await db.commit()
    work_id = work.id
    attempt_id = attempt.id

    monkeypatch.setattr(scheduler, "cancel", lambda work_id: True)
    notify = AsyncMock()
    monkeypatch.setattr(work_service, "_notify_force_terminated_deletions", notify)
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    deleted = await work_service.delete(work_id)

    assert deleted is True
    db.expire_all()
    persisted_work = await db.scalar(
        select(Work)
        .where(Work.id == work_id)
        .execution_options(include_historized=True)
    )
    persisted_attempt = await db.get(WorkAttempt, attempt_id)
    assert persisted_work is not None
    assert persisted_attempt is not None
    assert persisted_work.status == WorkStatus.ERROR
    assert persisted_work.deleted_at is not None
    assert persisted_work.lease_token is None
    assert persisted_attempt.status == WorkAttemptStatus.CANCELLED.value
    assert persisted_attempt.finished_at is not None
    assert persisted_attempt.retryable is False
    assert (persisted_attempt.data or {}).get("force_terminated") is True
    notify.assert_awaited_once()


@pytest.mark.asyncio
async def test_create_work_can_be_soft_deleted(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = _work(status=WorkStatus.CREATE)
    db = SimpleNamespace(commit=AsyncMock())
    emit = AsyncMock()
    force_terminate = AsyncMock(return_value=work)
    notify = AsyncMock()
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=work))
    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(work_service, "force_terminate", force_terminate)
    monkeypatch.setattr(work_service, "_notify_force_terminated_deletions", notify)
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    deleted = await work_service.delete(work.id)

    assert deleted is True
    assert work.deleted_at is not None
    db.commit.assert_awaited_once()
    emit.assert_awaited_once()
    force_terminate.assert_awaited_once_with(
        work.id,
        None,
        notify_terminal=False,
    )
    notify.assert_awaited_once_with([work])


@pytest.mark.asyncio
async def test_user_paused_active_work_can_be_soft_deleted(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = _work(
        status=WorkStatus.DISPATCH,
        paused=True,
        data={"pause_reasons": [work_service.PAUSE_USER]},
    )
    db = SimpleNamespace(commit=AsyncMock())
    emit = AsyncMock()
    force_terminate = AsyncMock(return_value=work)
    notify = AsyncMock()
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=work))
    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(work_service, "force_terminate", force_terminate)
    monkeypatch.setattr(work_service, "_notify_force_terminated_deletions", notify)
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    deleted = await work_service.delete(work.id)

    assert deleted is True
    assert work.deleted_at is not None
    db.commit.assert_awaited_once()
    emit.assert_awaited_once()
    force_terminate.assert_awaited_once_with(
        work.id,
        None,
        notify_terminal=False,
    )
    notify.assert_awaited_once_with([work])


@pytest.mark.asyncio
async def test_cleanup_preserves_retained_success_work(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch
) -> None:
    retained = _work(status=WorkStatus.SUCCESS)
    purgeable = _work(status=WorkStatus.SUCCESS)
    work_service.retain(retained, "goal_judgement")
    db.add_all([retained, purgeable])
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    await work_service.cleanup_all()

    kept = await db.scalar(
        select(Work)
        .where(Work.id == retained.id)
        .execution_options(include_historized=True)
    )
    purged = await db.scalar(
        select(Work)
        .where(Work.id == purgeable.id)
        .execution_options(include_historized=True)
    )
    assert kept is not None
    assert purged is None


@pytest.mark.asyncio
@pytest.mark.parametrize("terminal", [WorkStatus.SUCCESS, WorkStatus.ERROR])
async def test_cleanup_preserves_only_receipted_leaves_of_active_native_plans(
    db: AsyncSession, monkeypatch: pytest.MonkeyPatch, terminal: WorkStatus,
) -> None:
    root, leaf, proof = await _published_native_plan(db)
    leaf.status = WorkStatus.SUCCESS
    leaf.paused = False
    leaf.data = {"plan_step": 0}
    lookalike = _work(
        parent_id=root.id, status=WorkStatus.SUCCESS, lease_owner=NATIVE_TEXT_LEASE_OWNER,
        data={"plan_step": 0},
    )
    old_plan = _work(status=WorkStatus.PLAN)
    db.add_all([lookalike, old_plan])
    await db.flush()
    historical = _work(
        parent_id=old_plan.id, status=WorkStatus.SUCCESS, data={"plan_step": 0},
        deleted_at=datetime.now(timezone.utc),
    )
    db.add_all([historical, WorkAttempt(
        work_id=lookalike.id, attempt_number=1, phase="DISPATCH", status=WorkAttemptStatus.SUCCESS.value,
        worker_id=NATIVE_TEXT_LEASE_OWNER, lease_token=uuid4(), finished_at=datetime.now(timezone.utc),
        data={"native_plan_parent": proof},
    )])
    work_ids = [leaf.id, lookalike.id, historical.id]
    leaf_id = leaf.id
    await db.commit()
    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())

    await work_service.cleanup_all()

    remaining = select(Work.id).where(Work.id.in_(work_ids)).execution_options(include_historized=True)
    assert (await db.scalars(remaining)).all() == [leaf_id]

    root.status = terminal
    await db.commit()
    await work_service.cleanup_all()
    assert not (await db.scalars(remaining)).all()


@pytest.mark.asyncio
async def test_summarize_recent_counts_all_filtered_tasks(db: AsyncSession) -> None:
    marker = f"overview-{uuid4()}"
    db.add_all([
        _work(label=marker, status=WorkStatus.CREATE),
        _work(label=marker, status=WorkStatus.DISPATCH),
        _work(label=marker, status=WorkStatus.PLAN, paused=True),
        _work(label=marker, status=WorkStatus.SUCCESS),
        _work(label=marker, status=WorkStatus.ERROR, paused=True),
    ])
    await db.commit()

    total, summary = await work_service.summarize_recent(search=marker)
    errors = await work_service.get_recent(search=marker, errors_only=True)
    paused = await work_service.get_recent(search=marker, paused_only=True)
    paused_count = await work_service.count_recent(search=marker, paused_only=True)

    assert total == 5
    assert summary.running == 2
    assert summary.completed == 1
    assert summary.paused == 1
    assert summary.errors == 1
    assert [work.status for work in errors] == [WorkStatus.ERROR]
    assert [(work.status, work.paused) for work in paused] == [(WorkStatus.PLAN, True)]
    assert paused_count == 1
    for state in ({"errors_only": True}, {"paused_only": True}, {"active": True},
                  {"active": False}, {"paused_only": True, "active": True},
                  {"errors_only": True, "active": False}):
        page_total, overview = await work_service.summarize_recent(search=marker, **state)
        assert page_total == await work_service.count_recent(search=marker, **state)
        assert overview == summary


@pytest.mark.asyncio
async def test_recent_activity_filter_separates_active_work_items_from_history(
    db: AsyncSession,
) -> None:
    marker = f"activity-{uuid4()}"
    db.add_all([
        _work(label=marker, status=WorkStatus.CREATE),
        _work(label=marker, status=WorkStatus.EXEC),
        _work(label=marker, status=WorkStatus.PLAN, paused=True),
        _work(label=marker, status=WorkStatus.SUCCESS),
        _work(label=marker, status=WorkStatus.ERROR),
    ])
    await db.commit()

    active = await work_service.get_recent(search=marker, active=True)
    history = await work_service.get_recent(search=marker, active=False)
    active_count = await work_service.count_recent(search=marker, active=True)
    history_count = await work_service.count_recent(search=marker, active=False)

    assert {work.status for work in active} == {WorkStatus.CREATE, WorkStatus.EXEC}
    assert {work.status for work in history} == {
        WorkStatus.PLAN,
        WorkStatus.SUCCESS,
        WorkStatus.ERROR,
    }
    assert active_count == 2
    assert history_count == 3


@pytest.mark.asyncio
async def test_recent_topic_filter_applies_to_rows_count_and_summary(
    db: AsyncSession,
) -> None:
    topic = Topic(title=f"Topic {uuid4()}")
    other_topic = Topic(title=f"Other {uuid4()}")
    db.add_all([topic, other_topic])
    await db.flush()
    db.add_all([
        _work(topic_id=topic.id, status=WorkStatus.SUCCESS),
        _work(topic_id=topic.id, status=WorkStatus.ERROR),
        _work(topic_id=other_topic.id, status=WorkStatus.EXEC),
    ])
    await db.commit()

    work_items = await work_service.get_recent(topic_id=topic.id)
    count = await work_service.count_recent(topic_id=topic.id)
    total, summary = await work_service.summarize_recent(topic_id=topic.id)

    assert {work.topic_id for work in work_items} == {topic.id}
    assert count == total == 2
    assert summary.completed == 1
    assert summary.errors == 1
    assert summary.running == 0


@pytest.mark.asyncio
async def test_recent_date_range_is_inclusive_and_updates_summary(db: AsyncSession) -> None:
    marker = f"period-{uuid4()}"
    db.add_all([
        _work(
            label=marker,
            status=WorkStatus.SUCCESS,
            created_at=datetime(2025, 2, 1, 0, 0, tzinfo=timezone.utc),
        ),
        _work(
            label=marker,
            status=WorkStatus.ERROR,
            created_at=datetime(2025, 3, 1, 23, 59, tzinfo=timezone.utc),
        ),
        _work(
            label=marker,
            status=WorkStatus.DISPATCH,
            created_at=datetime(2025, 3, 2, 0, 0, tzinfo=timezone.utc),
        ),
    ])
    await db.commit()

    work_items = await work_service.get_recent(
        search=marker,
        date_from=date(2025, 2, 1),
        date_to=date(2025, 3, 1),
    )
    total, summary = await work_service.summarize_recent(
        search=marker,
        date_from=date(2025, 2, 1),
        date_to=date(2025, 3, 1),
    )

    assert {work.status for work in work_items} == {WorkStatus.SUCCESS, WorkStatus.ERROR}
    assert total == 2
    assert summary.completed == 1
    assert summary.errors == 1
    assert summary.running == 0


@pytest.mark.asyncio
async def test_recent_work_items_and_children_use_opposite_creation_order(
    db: AsyncSession,
) -> None:
    marker = f"chronology-{uuid4()}"
    oldest = datetime(2025, 1, 1, tzinfo=timezone.utc)
    newest = datetime(2025, 1, 3, tzinfo=timezone.utc)
    older_root = _work(
        label=marker,
        created_at=oldest,
        updated_at=newest,
    )
    newer_root = _work(
        label=marker,
        created_at=newest,
        updated_at=oldest,
    )
    older_child = _work(
        label="older-child",
        parent_id=older_root.id,
        created_at=oldest,
    )
    newer_child = _work(
        label="newer-child",
        parent_id=older_root.id,
        created_at=newest,
    )
    db.add_all([older_root, newer_root, newer_child, older_child])
    await db.commit()

    recent = await work_service.get_recent(search=marker)
    children = await work_service.get_children(older_root.id)

    assert [work.id for work in recent] == [newer_root.id, older_root.id]
    assert [work.id for work in children] == [older_child.id, newer_child.id]


@pytest.mark.asyncio
async def test_delete_soft_deletes_children_before_parent(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work(status=WorkStatus.SUCCESS)
    child = _work(parent_id=parent.id, status=WorkStatus.SUCCESS)
    grandchild = _work(parent_id=child.id, status=WorkStatus.SUCCESS)
    sibling = _work(parent_id=parent.id, status=WorkStatus.SUCCESS)
    children_by_parent = {
        parent.id: [child, sibling],
        child.id: [grandchild],
        grandchild.id: [],
        sibling.id: [],
    }
    db = SimpleNamespace(commit=AsyncMock())
    emit = AsyncMock()

    def _children_for(work_id: UUID) -> list[Work]:
        return children_by_parent[work_id]

    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(
        work_service,
        "get_children",
        AsyncMock(side_effect=_children_for),
    )
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    deleted = await work_service.delete(parent.id)

    assert deleted is True
    assert grandchild.deleted_at is not None
    assert child.deleted_at is not None
    assert sibling.deleted_at is not None
    assert parent.deleted_at is not None
    db.commit.assert_awaited_once()
    assert [call.args[2]["id"] for call in emit.await_args_list] == [
        str(grandchild.id),
        str(child.id),
        str(sibling.id),
        str(parent.id),
    ]


@pytest.mark.asyncio
async def test_delete_spares_other_agent_subtree(monkeypatch: pytest.MonkeyPatch) -> None:
    # Deletion does not cross an agent boundary: delegated work owned by another agent survives.
    # Pausing does cascade, though that behavior is not tested here.
    parent = _work(agent_id=1, status=WorkStatus.SUCCESS)
    same_child = _work(parent_id=parent.id, agent_id=1, status=WorkStatus.SUCCESS)
    delegated = _work(parent_id=parent.id, agent_id=2)          # Another agent.
    delegated_child = _work(parent_id=delegated.id, agent_id=2)  # Other agent's subtree.
    children_by_parent = {
        parent.id: [same_child, delegated],
        same_child.id: [],
        delegated.id: [delegated_child],
        delegated_child.id: [],
    }
    db = SimpleNamespace(commit=AsyncMock())
    emit = AsyncMock()
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=parent))
    monkeypatch.setattr(
        work_service, "get_children", AsyncMock(side_effect=lambda tid: children_by_parent[tid])
    )
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    await work_service.delete(parent.id)

    assert parent.deleted_at is not None
    assert same_child.deleted_at is not None          # Same agent: deleted.
    assert delegated.deleted_at is None               # Other agent: preserved.
    assert delegated_child.deleted_at is None         # Its subtree is preserved too.
    emitted = [call.args[2]["id"] for call in emit.await_args_list]
    assert emitted == [str(same_child.id), str(parent.id)]


@pytest.mark.asyncio
async def test_pause_tree_marks_non_terminal_descendants(db: AsyncSession, monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work(status=WorkStatus.PLAN)
    child = _work(parent_id=parent.id, status=WorkStatus.DISPATCH)
    done = _work(parent_id=parent.id, status=WorkStatus.SUCCESS)
    db.add_all([parent, child, done])
    await db.flush()
    emit = AsyncMock()
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    result = await work_service.pause_tree(parent.id)

    assert result is parent
    assert parent.paused is True
    assert child.paused is True
    assert done.paused is False
    # Persistence is the guarantee; individual refresh calls are incidental.
    await db.refresh(child)
    assert child.paused is True
    assert [call.args[2]["id"] for call in emit.await_args_list] == [str(parent.id), str(child.id)]


@pytest.mark.asyncio
async def test_resume_tree_restarts_paused_parent_when_current_child_is_done(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # A plan parent paused by a human may have its current step finish while paused. Resuming it
    # must advance the plan with paused=False and status PLAN.
    parent = _work(
        status=WorkStatus.PLAN,
        paused=True,
        data={"pause_reasons": ["user", "plan"]},
        plan={"steps": [{"label": "A", "objective": "oA"}], "cursor": 0},
    )
    child = _work(parent_id=parent.id, status=WorkStatus.SUCCESS, data={"plan_step": 0})
    db.add_all([parent, child])
    await db.flush()
    emit = AsyncMock()
    monkeypatch.setattr(work_service.websocket, "emit", emit)

    result = await work_service.resume_tree(parent.id)

    assert result is parent
    assert parent.paused is False
    assert parent.status == WorkStatus.PLAN
    assert child.status == WorkStatus.SUCCESS
    await db.refresh(parent)
    assert not parent.paused and parent.status == WorkStatus.PLAN
    assert [call.args[2]["id"] for call in emit.await_args_list] == [str(parent.id)]


@pytest.mark.asyncio
@pytest.mark.parametrize("native_owned", [False, True])
async def test_pause_tree_interrupts_running_action_and_requeues_exec(
    db: AsyncSession,
    monkeypatch: pytest.MonkeyPatch,
    native_owned: bool,
) -> None:
    # Pausing interrupts an EXEC work already running in the scheduler and returns it to
    # DISPATCH so it can be restarted after resumption.
    from app.work import scheduler

    running = _work(
        status=WorkStatus.EXEC,
        lease_owner=NATIVE_TEXT_LEASE_OWNER if native_owned else None,
    )
    idle_child = _work(parent_id=running.id, status=WorkStatus.CREATE)
    db.add_all([running, idle_child])
    await db.flush()
    emit = AsyncMock()
    cancelled: list[UUID] = []

    def _cancel(work_id: UUID) -> bool:
        cancelled.append(work_id)
        return work_id == running.id  # Only the root is actually running.

    monkeypatch.setattr(work_service.websocket, "emit", emit)
    monkeypatch.setattr(scheduler, "cancel", _cancel)

    if native_owned:
        with pytest.raises(work_service.WorkEditConflict):
            await work_service.pause_tree(running.id)
        assert not running.paused and not idle_child.paused
        assert running.status == WorkStatus.EXEC
        assert cancelled == []
        emit.assert_not_awaited()
        return

    result = await work_service.pause_tree(running.id)

    assert result is running
    assert running.paused is True
    assert idle_child.paused is True
    # Cancel the running action for every non-terminal descendant.
    assert cancelled == [running.id, idle_child.id]
    # Reclassify the interrupted execution as DISPATCH so it can restart on resume.
    assert running.status == WorkStatus.DISPATCH
    assert idle_child.status == WorkStatus.CREATE
    await db.refresh(running)
    assert running.paused and running.status == WorkStatus.DISPATCH


@pytest.mark.asyncio
@pytest.mark.parametrize("native_owned", [False, True])
async def test_preempt_running_agent_tasks_requeues_exec(
    monkeypatch: pytest.MonkeyPatch,
    native_owned: bool,
) -> None:
    from app.work import scheduler

    running = _work(status=WorkStatus.EXEC, agent_id=7,
                    lease_owner=NATIVE_TEXT_LEASE_OWNER if native_owned else None)
    requested = _work(agent_id=7)
    db = SimpleNamespace(
        commit=AsyncMock(),
        refresh=AsyncMock(),
        scalars=AsyncMock(return_value=SimpleNamespace(all=lambda: [])),
    )
    emit = AsyncMock()

    monkeypatch.setattr(work_service, "get_db", lambda: db)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=running))
    monkeypatch.setattr(work_service.websocket, "emit", emit)
    monkeypatch.setattr(
        scheduler,
        "running_work_ids_for_agent",
        lambda agent_id, *, exclude_work_id=None: [running.id]
        if agent_id == 7 and exclude_work_id == requested.id
        else [],
    )
    monkeypatch.setattr(scheduler, "cancel", lambda work_id: work_id == running.id)

    preempted = await work_service.preempt_running_agent_work_items(
        7,
        exclude_work_id=requested.id,
    )

    db.commit.assert_awaited_once()
    if native_owned:
        assert preempted == []
        assert running.status == WorkStatus.EXEC
        emit.assert_not_awaited()
    else:
        assert preempted == [running.id]
        assert running.status == WorkStatus.DISPATCH
        assert emit.await_args.args[2]["id"] == str(running.id)


@pytest.mark.asyncio
async def test_concurrent_preemption_signals_the_same_claim_only_once(committed_database, monkeypatch):
    from app.agent.models import Agent, Title
    from app.work import scheduler
    from core.database import get_db_session
    from core.user.models import User

    async with get_db_session() as db:
        owner = User(email=f"preemption-{uuid4()}@example.test", hashed_password="synthetic")
        title = Title(label="Synthetic preemption", gender="X")
        db.add_all([owner, title])
        await db.flush()
        agent = Agent(code=f"preemption-{uuid4()}", first_name="Synthetic", last_name="Preemption",
                      user_id=owner.id, title_id=title.id)
        db.add(agent)
        await db.flush()
        running = _work(agent_id=agent.id, status=WorkStatus.EXEC, lease_token=uuid4(),
                        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=2))
        db.add(running)
        agent_id, work_id = agent.id, running.id

    cancelled = []
    emit = AsyncMock()

    def cancel(identifier):
        cancelled.append(identifier)
        return True

    monkeypatch.setattr(scheduler, "cancel", cancel)
    monkeypatch.setattr(work_service.websocket, "emit", emit)
    writers: set[int] = set()

    async def preempt():
        async with get_db_session() as writer:
            writers.add(await writer.scalar(select(func.pg_backend_pid())))
            return await work_service.preempt_running_agent_work_items(agent_id, exclude_work_id=uuid4())

    async with asyncio.TaskGroup() as work:
        async with get_db_session() as guard:
            await guard.execute(select(Work.id).where(Work.id == work_id).with_for_update())
            attempts = [work.create_task(preempt()) for _ in range(2)]
            # Both writers reach a contested row before the guard releases it.
            async with asyncio.timeout(10):
                while len(writers) < 2 or not all([
                    await guard.scalar(select(func.cardinality(func.pg_blocking_pids(pid)))) for pid in writers
                ]):
                    await asyncio.sleep(0.02)

    assert sorted(attempt.result() for attempt in attempts) == [[], [work_id]]
    assert cancelled == [work_id]
    emit.assert_awaited_once()
    async with get_db_session() as db:
        current = await db.get(Work, work_id)
        assert current is not None and current.status == WorkStatus.DISPATCH and current.cancel_requested


@pytest.mark.asyncio
async def test_is_auto_approved_walks_ancestors(monkeypatch: pytest.MonkeyPatch) -> None:
    root = _work(auto_approve=True)
    child = _work(parent_id=root.id)
    grandchild = _work(parent_id=child.id)
    plain = _work()
    by_id = {root.id: root, child.id: child, grandchild.id: grandchild, plain.id: plain}

    monkeypatch.setattr(
        work_service, "get_by_id", AsyncMock(side_effect=lambda tid: by_id.get(tid))
    )

    # Historical flags are readable but grant no authority, including to descendants.
    assert await work_service.is_auto_approved(grandchild) is False
    assert await work_service.is_auto_approved(child) is False
    assert await work_service.is_auto_approved(root) is False
    # Without a local flag or flagged ancestor, return False.
    assert await work_service.is_auto_approved(plain) is False


@pytest.mark.asyncio
async def test_is_auto_approved_stops_at_agent_boundary(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # auto_approve root for agent 1 -> work for agent 2 -> child_work for agent 2.
    root = _work(auto_approve=True, agent_id=1)
    peer = _work(parent_id=root.id, agent_id=2)
    peer_child = _work(parent_id=peer.id, agent_id=2)
    # A child_work owned by the same agent as the root preserves inheritance.
    same_agent_child = _work(parent_id=root.id, agent_id=1)
    by_id = {root.id: root, peer.id: peer, peer_child.id: peer_child,
             same_agent_child.id: same_agent_child}
    monkeypatch.setattr(
        work_service, "get_by_id", AsyncMock(side_effect=lambda tid: by_id.get(tid))
    )

    # Root auto_approve does not cross the agent boundary.
    assert await work_service.is_auto_approved(peer) is False
    assert await work_service.is_auto_approved(peer_child) is False
    # Same-agent lineage does not restore retired authority either.
    assert await work_service.is_auto_approved(root) is False
    assert await work_service.is_auto_approved(same_agent_child) is False


@pytest.mark.asyncio
async def test_apply_source_lineage_nests_under_source(monkeypatch: pytest.MonkeyPatch) -> None:
    parent = _work()
    goal_id = uuid4()
    source = _work(
        parent_id=parent.id,
        goal_id=goal_id,
        reasoning_effort_override="xhigh",
        data={"language": "fr"},
    )
    monkeypatch.setattr(
        work_service, "get_by_id", AsyncMock(return_value=source)
    )

    new = WorkCreate(label="Continuation", objective="obj")
    await work_service.apply_source_lineage(new, source.id)

    assert new.source_work_id == source.id
    # Call-stack model: a delegated child_work becomes a direct child of its creator rather than
    # a sibling, even when the source already has a parent.
    assert new.parent_id == source.id
    assert (new.data or {}).get("delegated") is True
    assert (new.data or {}).get("language") == "fr"
    assert new.goal_id == goal_id
    assert new.reasoning_effort_override == "xhigh"


@pytest.mark.asyncio
async def test_apply_goal_lineage_inherits_parent_goal(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    goal_id = uuid4()
    parent = _work(goal_id=goal_id)
    db = SimpleNamespace(scalar=AsyncMock(return_value=goal_id))
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    new = WorkCreate(label="Planned child", objective="obj", parent_id=parent.id)

    await work_service.apply_goal_lineage(new)

    assert new.goal_id == goal_id
    db.scalar.assert_awaited_once()


@pytest.mark.asyncio
async def test_apply_goal_lineage_preserves_explicit_goal(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    explicit_goal_id = uuid4()
    lookup = AsyncMock()
    monkeypatch.setattr(work_service, "get_by_id", lookup)
    new = WorkCreate(
        label="Explicit lineage",
        objective="obj",
        parent_id=uuid4(),
        goal_id=explicit_goal_id,
    )

    await work_service.apply_goal_lineage(new)

    assert new.goal_id == explicit_goal_id
    lookup.assert_not_awaited()


@pytest.mark.asyncio
async def test_reasoning_effort_override_is_inherited_from_parent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    parent_id = uuid4()
    db = SimpleNamespace(scalar=AsyncMock(return_value="xhigh"))
    monkeypatch.setattr(work_service, "get_db", lambda: db)
    new = WorkCreate(label="Planned child", objective="obj", parent_id=parent_id)

    await work_service.apply_reasoning_effort_lineage(new)

    assert new.reasoning_effort_override == "xhigh"
    db.scalar.assert_awaited_once()


@pytest.mark.asyncio
async def test_apply_source_lineage_preserves_explicit_child_language(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    source = _work(data={"language": "fr"})
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=source))

    new = WorkCreate(
        label="English deliverable",
        objective="Write in English",
        data={"language": "en"},
    )
    await work_service.apply_source_lineage(new, source.id)

    assert (new.data or {}).get("language") == "en"


@pytest.mark.asyncio
async def test_apply_source_lineage_root_source_becomes_child(monkeypatch: pytest.MonkeyPatch) -> None:
    source = _work()  # Root work item (parent_id=None).
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=source))

    new = WorkCreate(label="Continuation", objective="obj")
    await work_service.apply_source_lineage(new, source.id)

    # With a root source, the new work item becomes a true child child_work.
    assert new.source_work_id == source.id
    assert new.parent_id == source.id


@pytest.mark.asyncio
async def test_apply_source_lineage_none_is_noop(monkeypatch: pytest.MonkeyPatch) -> None:
    called = AsyncMock()
    monkeypatch.setattr(work_service, "get_by_id", called)

    new = WorkCreate(label="Root", objective="obj")
    await work_service.apply_source_lineage(new, None)

    assert new.source_work_id is None
    assert new.parent_id is None
    called.assert_not_awaited()


@pytest.mark.asyncio
async def test_apply_source_lineage_keeps_explicit_parent(monkeypatch: pytest.MonkeyPatch) -> None:
    explicit_parent = uuid4()
    source_parent = _work()
    source = _work(parent_id=source_parent.id)
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=source))

    new = WorkCreate(label="Continuation", objective="obj", parent_id=explicit_parent)
    await work_service.apply_source_lineage(new, source.id)

    # Never overwrite an existing parent.
    assert new.source_work_id == source.id
    assert new.parent_id == explicit_parent


@pytest.mark.asyncio
async def test_approval_action_denies_agent_interlocutor(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=None))

    # Ask a human caller without auto_approve for approval in the room.
    assert await work_service.approval_action(_work(ai=False)) == "ask"
    # The current manager receives the request even when work originates from an agent.
    assert await work_service.approval_action(_work(ai=True)) == "ask"


@pytest.mark.asyncio
async def test_approval_action_auto_approve_beats_agent_denial(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=None))

    # Historical approval flags cannot authorize agent-to-agent work.
    assert await work_service.approval_action(_work(ai=True, auto_approve=True)) == "ask"


@pytest.mark.asyncio
async def test_approval_action_auto_approve_inherited_from_ancestor(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    root = _work(auto_approve=True)
    child = _work(ai=True, parent_id=root.id)
    by_id = {root.id: root, child.id: child}
    monkeypatch.setattr(
        work_service, "get_by_id", AsyncMock(side_effect=lambda tid: by_id.get(tid))
    )

    # An ancestor cannot grant one-action authority to a child_work.
    assert await work_service.approval_action(child) == "ask"
