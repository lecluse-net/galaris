"""Verify settlement and recovery across independent PostgreSQL connections."""

import asyncio
from datetime import datetime, timedelta, timezone
import json
from uuid import uuid4

import pytest
from sqlalchemy import select, text

from app.agent.contracts import ExecutionResult
from app.task import native_outcome, scheduler
from app.task.models import Task, TaskAttempt, TaskAttemptStatus, TaskStatus
from app.task.tests.test_budget import _agents
from core.database import NativePostgresError
from core.params import runtime_settings


@pytest.mark.asyncio
async def test_expired_claims_use_native_policy_for_standard_drivers_and_keep_effect_evidence(inference_db, monkeypatch):
    from app import agent as agent_domain
    from core.native_runtime import RuntimeFeature, runtime_binary

    from core.util import get_encryption_service

    assert runtime_binary(RuntimeFeature.HARNESS_CHECKPOINT_POLICY)
    db = inference_db
    cases = [
        ("internal", "r", {"version": 5, "resume_safe": True, "effects": [{"status": "started"}]}, False),
        ("internal", "r", {"version": 5, "resume_reconcilable": True, "effects": [{
            "status": "started", "tool_name": "file_create", "native_document_creation": True,
            "arguments": {"path": "document://"}, "operation_id": str(uuid4()),
        }]}, True),
        ("claude_embedded", "r", {"format": "galaris.claude-effects/v1", "effects": [{
            "status": "started", "tool_name": "file_create",
        }]}, False),
        ("claude_embedded", "r", {"format": "galaris.claude-effects/v1", "effects": [{
            "status": "started", "tool_name": "console_exec", "operation_id": str(uuid4()),
            "recovery_scope": "synthetic-binding",
        }]}, True),
        ("hermes", "pending:synthetic", {"execution_strategy": "kanban"}, False),
        ("hermes", "pending:synthetic", {"execution_strategy": "kanban", "idempotency_key": "existing-op"}, True),
        ("openai_messages", "x" * 64, {"version": 1, "run_context": "synthetic-authority"}, True),
        ("foreign-test", "opaque", {"receipt": "retained"}, True),
    ]
    seen = []

    def foreign_only(task):
        seen.append(task.data["_agent_run_checkpoint"]["driver_code"])
        assert seen[-1] == "foreign-test"
        return True

    monkeypatch.setattr(agent_domain, "has_resumable_run_checkpoint", foreign_only)
    monkeypatch.setattr(runtime_settings, "TASK_ACTION_MAX_ATTEMPTS", 3)
    settled = []
    owned_cases = [(*case, uuid4()) for case in cases]
    for mode in ("authenticated", "wrong-task", "unreadable", "duplicate-operation"):
        task_id, run_id, attempt_id, operation_id = uuid4(), uuid4(), uuid4(), uuid4()
        receipt = {"operation_id": str(operation_id), "policy": "non_idempotent",
                   "call": {"call_id": "save-once", "name": "file_create", "arguments": {}}, "content": None}
        receipts = [receipt]
        if mode == "duplicate-operation":
            receipts = [{**receipt, "content": "{}"}, {**receipt, "call": {**receipt["call"], "call_id": "save-again"}}]
        journal = {
            "origin": {"agent_id": 1, "attempt_id": str(attempt_id), "run_id": str(run_id), "model_id": 1,
                       "model_code": "synthetic", "task_id": str(uuid4() if mode == "wrong-task" else task_id)},
            "provider_id": 1, "provider_url": "https://example.invalid", "model_name": "synthetic",
            "prompt": "Synthetic", "instructions": "", "tools": [], "policies": {"file_create": "non_idempotent"},
            "request_limit": 3, "tool_limit": 3,
            "inferences": [{"id": str(uuid4()), "attempt_id": str(attempt_id), "receipts": receipts}],
        }
        sealed = get_encryption_service().encrypt(json.dumps(journal)) if mode != "unreadable" else "invalid-token"
        owned_cases.append(("rust_task_pilot", str(run_id), {"version": 3, "sealed_task_loop": sealed},
                            mode == "authenticated", task_id))
    for driver, run_id, data, can_resume, task_id in owned_cases:
        envelope = {"schema_version": 1, "status": "running", "driver_code": driver,
                    "runtime_run_id": run_id, "data": data}
        task = Task(id=task_id, label=f"Synthetic expired {driver}", status=TaskStatus.EXEC, lease_token=uuid4(),
                    lease_expires_at=datetime.now(timezone.utc) - timedelta(seconds=2),
                    data={"_agent_run_checkpoint": envelope})
        db.add(task)
        await db.flush()
        attempt = TaskAttempt(task_id=task.id, phase=TaskStatus.DISPATCH.value, worker_id="synthetic",
                              attempt_number=1, lease_token=task.lease_token)
        db.add(attempt)
        settled.append((task, attempt, envelope, can_resume))
    await db.commit()

    await native_outcome.recover()

    for task, attempt, envelope, can_resume in settled:
        await db.refresh(task)
        await db.refresh(attempt)
        assert task.lease_token is None and task.data["_agent_run_checkpoint"] == envelope
        assert task.status == (TaskStatus.DISPATCH if can_resume else TaskStatus.ERROR)
        assert (task.next_attempt_at is not None) == can_resume
        assert attempt.finished_at is not None and attempt.retryable == can_resume
    assert seen == ["foreign-test"]


@pytest.mark.asyncio
async def test_closed_task_and_attempt_share_one_commit_and_keep_the_final_result(inference_db):
    assert native_outcome.supported()
    db = inference_db
    lease = uuid4()
    task = Task(label="Synthetic committed result", status=TaskStatus.SUCCESS, lease_token=lease)
    outcome = ExecutionResult(prompt="Synthetic", result="Already finished", success=True, cost=0.25)
    task.set_execution_result(outcome)
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase=TaskStatus.DISPATCH.value,
                          worker_id="synthetic", lease_token=lease, data={"receipt": "retained"})
    db.add(attempt)
    await db.execute(text("""
        CREATE FUNCTION synthetic_reject_task_closure() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RAISE EXCEPTION 'synthetic attempt settlement failure';
        END;
        $$;
    """))
    await db.execute(text("""
        CREATE TRIGGER synthetic_reject_task_closure BEFORE UPDATE ON task_attempts
        FOR EACH ROW EXECUTE FUNCTION synthetic_reject_task_closure()
    """))
    await db.commit()
    task_id, original_revision = task.id, task.revision

    with pytest.raises(NativePostgresError, match="synthetic attempt settlement failure"):
        await scheduler._complete_claim(task_id, TaskStatus.DISPATCH, lease)
    await db.refresh(task)
    await db.refresh(attempt)
    assert task.lease_token == lease and task.revision == original_revision
    assert attempt.status == TaskAttemptStatus.CLAIMED.value and attempt.finished_at is None
    await db.execute(text("DROP TRIGGER synthetic_reject_task_closure ON task_attempts"))
    await db.commit()

    await asyncio.gather(
        scheduler._complete_claim(task_id, TaskStatus.DISPATCH, lease),
        scheduler._release_cancelled_claim(task_id, lease),
    )
    await db.refresh(task)
    await db.refresh(attempt)
    assert task.lease_token is None and task.revision == original_revision + 1
    assert task.status == TaskStatus.SUCCESS and task.get_execution_result() == outcome
    assert attempt.status == TaskAttemptStatus.SUCCESS.value
    assert attempt.data == {"receipt": "retained"}
    finished_at = attempt.finished_at
    assert finished_at is not None
    await db.commit()

    await scheduler._fail_claim(task_id, TaskStatus.DISPATCH, lease, TimeoutError("Late worker"))
    await db.refresh(task)
    await db.refresh(attempt)
    assert task.revision == original_revision + 1 and attempt.finished_at == finished_at


@pytest.mark.asyncio
async def test_recovery_skips_live_and_locked_leases_and_never_replays_inline(inference_db, monkeypatch):
    assert native_outcome.supported()
    db = inference_db
    monkeypatch.setattr(runtime_settings, "TASK_ACTION_MAX_ATTEMPTS", 3)
    monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_TOKENS", 0)
    monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_COST", 0.0)
    monkeypatch.setattr(runtime_settings, "TASK_ROOT_MAX_SECONDS", 0)
    agent, *_ = await _agents(db)
    inline = Task(label="Synthetic interactive call", status=TaskStatus.DISPATCH, agent_id=agent.id, paused=True)
    normal_lease = uuid4()
    now = datetime.now(timezone.utc)
    normal = Task(label="Synthetic background action", status=TaskStatus.DISPATCH,
                  agent_id=agent.id, lease_token=normal_lease, lease_expires_at=now + timedelta(minutes=5))
    delivery_lease = uuid4()
    delivery = Task(label="Synthetic delivery with unknown outcome", status=TaskStatus.DISPATCH,
                    agent_id=agent.id, lease_token=delivery_lease, lease_expires_at=now - timedelta(seconds=1),
                    attempt_count=1, data={"_delivery_receipt": {"status": "started"}})
    legacy = Task(label="Synthetic legacy lease without an attempt", status=TaskStatus.DISPATCH,
                  lease_token=uuid4(), lease_expires_at=now - timedelta(seconds=1))
    db.add_all([inline, normal, delivery, legacy])
    await db.flush()
    db.add(TaskAttempt(task_id=normal.id, attempt_number=1, phase=TaskStatus.DISPATCH.value,
                       worker_id="synthetic", lease_token=normal_lease))
    db.add(TaskAttempt(task_id=delivery.id, attempt_number=1, phase=TaskStatus.DISPATCH.value,
                       worker_id="synthetic", lease_token=delivery_lease))
    await db.commit()
    inline_id = inline.id
    # A priority wakeup can reach the queue before the next expiry scan.
    # It must not bypass recovery by overwriting the old lease.
    assert await scheduler._claim_specific(delivery.id, priority=0) is None
    assert await scheduler._next_task(set(), set()) is None

    inline_lease = await scheduler.claim_inline_execution(inline_id)
    await db.refresh(inline)
    inline.lease_expires_at = now - timedelta(seconds=1)
    await db.commit()

    # A worker holding this row prevents the recovery scan from seeing it.
    await db.execute(select(Task.id).where(Task.id == inline_id).with_for_update())
    await asyncio.wait_for(native_outcome.recover(), timeout=10)
    await db.refresh(inline)
    await db.refresh(normal)
    assert inline.lease_token == inline_lease and normal.lease_token == normal_lease
    normal.lease_expires_at = now - timedelta(seconds=1)
    await db.commit()

    await asyncio.gather(native_outcome.recover(), native_outcome.recover())
    await db.refresh(inline)
    await db.refresh(normal)
    attempts = {
        row.lease_token: row for row in await db.scalars(select(TaskAttempt).where(
            TaskAttempt.lease_token.in_([inline_lease, normal_lease, delivery_lease]),
        ))
    }
    assert inline.status == TaskStatus.ERROR and inline.next_attempt_at is None and inline.lease_token is None
    assert inline.consecutive_failures == 1
    result = inline.get_execution_result()
    assert result is not None and not result.success
    assert attempts[inline_lease].status == TaskAttemptStatus.ERROR.value
    assert attempts[inline_lease].data["inline_execution"] is True
    assert normal.status == TaskStatus.DISPATCH and normal.next_attempt_at is not None and normal.lease_token is None
    assert normal.consecutive_failures == 1
    assert attempts[normal_lease].status == TaskAttemptStatus.RETRY.value
    await db.refresh(delivery)
    assert delivery.status == TaskStatus.ERROR and delivery.next_attempt_at is None and delivery.lease_token is None
    assert delivery.data["_delivery_receipt"] == {"status": "started"} and delivery.attempt_count == 1
    assert attempts[delivery_lease].status == TaskAttemptStatus.ERROR.value
    await db.refresh(legacy)
    assert legacy.status == TaskStatus.DISPATCH and legacy.next_attempt_at is not None and legacy.lease_token is None
