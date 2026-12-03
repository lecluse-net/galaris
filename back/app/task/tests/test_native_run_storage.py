"""Verify the native Task writer through the public execution port and PostgreSQL."""

import asyncio
from datetime import datetime, timedelta, timezone
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
import pytest_asyncio
from sqlalchemy import text

from app.agent.contracts import (
    AIMessage, AgentRunCheckpoint, AgentRunEventV1, AgentRunIdentityV1, ExecutionResult, StaleAgentRunError,
)
from app.agent import HarnessCheckpointError
from app.harness.native_checkpoint_policy import restore_native_task_checkpoint
from app.task import checkpoint_storage, native_run_storage, scheduler, task_service
from app.task.agent_adapter import SqlAlchemyAgentTaskAdapter
from app.task.models import Task, TaskAttempt, TaskStatus
from core import websocket
from core.database import NativePostgresError, get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from core.user import UserModel, user_identity_context
from core.util import get_encryption_service


_OBJECTIVE = "<p>Use a synthetic receipt.</p>"


@pytest_asyncio.fixture
async def native_run(committed_database, monkeypatch):
    assert native_run_storage.supported()
    run, token = uuid4(), uuid4()
    async with get_db_session() as db:
        actor = UserModel(email="native-run-auditor@example.test", hashed_password="unused", is_active=True)
        task = Task(label="Native durable run", objective=_OBJECTIVE, status=TaskStatus.EXEC,
                    lease_token=token, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
                    data={"working_set": {"version": 1, "resources": []},
                          "_agent_run_identity": {"request_run_id": str(run)}})
        db.add_all([task, actor])
        await db.flush()
        attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="DISPATCH", worker_id="synthetic",
                              status="CLAIMED", lease_token=token, data={"trace": "keep"})
        db.add(attempt)
    monkeypatch.setattr(checkpoint_storage, "store_checkpoint",
                        AsyncMock(side_effect=AssertionError("The ORM wrote a checkpoint.")))
    monkeypatch.setattr(task_service, "save", AsyncMock(side_effect=AssertionError("The ORM wrote the run.")))
    native_run_storage.start()
    try:
        yield task.id, attempt.id, run, actor
    finally:
        await native_run_storage.stop()


def _checkpoint(run, *history, effects=()):
    return {"request_run_id": str(run), "runtime_run_id": "synthetic",
            "status": "running", "data": {"message_history": list(history), "effects": list(effects)}}


async def _write(native_run, checkpoint, *, base=None, result=None, objective=_OBJECTIVE, private_journal=None):
    task, attempt, _, _ = native_run
    return await SqlAlchemyAgentTaskAdapter().persist_agent_run_state(
        task, expected_attempt_id=attempt, expected_objective=objective,
        data_patch={"_agent_run_checkpoint": checkpoint}, checkpoint_base=base, execution_result=result,
        private_journal=private_journal,
    )


def _private(native_run, content, version=3):
    task, attempt, run, _ = native_run
    data = {"version": version, "objective_fingerprint": "synthetic-binding"}
    checkpoint = {"driver_code": "rust_task_pilot", "request_run_id": str(run), "runtime_run_id": str(run),
                  "status": "running", "data": data}
    journal = {
        "origin": {"agent_id": 1, "attempt_id": str(attempt), "run_id": str(run), "model_id": 1,
                   "model_code": "synthetic", "task_id": str(task)},
        "provider_id": 1, "provider_url": "https://example.invalid", "model_name": "synthetic",
        "prompt": content, "instructions": "", "tools": [], "policies": {"file_create": "non_idempotent"},
        "request_limit": 3, "tool_limit": 3, "inferences": [],
    }
    if version == 4:
        journal["policies"] = {"load_skill": "read"}
        journal["skills"] = [{"identity": {"id": "synthetic", "code": "synthetic", "owner_agent_id": None,
                                          "package_id": None, "eager": False}, "description": "Synthetic", "guide": None}]
    return checkpoint, journal


@pytest.mark.asyncio
@pytest.mark.parametrize("version", [3, 4])
async def test_private_task_journal_is_bound_sealed_and_recoverable_without_plaintext(native_run, monkeypatch, version):
    assert runtime_binary(RuntimeFeature.TASK_PRIVATE_CHECKPOINT)
    task_id, attempt_id, run, _ = native_run
    checkpoint, journal = _private(native_run, "Privé synthétique\x00😀", version)
    websocket_frames = AsyncMock()
    monkeypatch.setattr(websocket, "has_event_interest", lambda *_: True)
    monkeypatch.setattr(websocket, "emit", websocket_frames)
    revision = await _write(native_run, checkpoint, private_journal=journal)
    assert revision is not None
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        stored = task.data["_agent_run_checkpoint"]
        assert stored == attempt.data["agent_checkpoint"]
        assert {k: v for k, v in stored["data"].items() if k != "sealed_task_loop"} == checkpoint["data"]
        assert "Privé synthétique" not in str(websocket_frames.await_args)
        cipher = get_encryption_service()
        assert json.loads(cipher.decrypt(stored["data"]["sealed_task_loop"])) == journal
    supplied = AgentRunCheckpoint("rust_task_pilot", str(run), "running", data=stored["data"])
    assert await asyncio.to_thread(restore_native_task_checkpoint, supplied, task_id) == journal
    legacy = AgentRunCheckpoint(
        "rust_task_pilot", str(run), "running",
        data={**checkpoint["data"], "sealed_task_loop": cipher.encrypt(json.dumps(journal))},
    )
    assert await asyncio.to_thread(restore_native_task_checkpoint, legacy, task_id) == journal
    with pytest.raises(HarnessCheckpointError):
        await asyncio.to_thread(restore_native_task_checkpoint, supplied, uuid4())
    altered = AgentRunCheckpoint(
        "rust_task_pilot", str(run), "running",
        data={**checkpoint["data"], "sealed_task_loop": "invalid-synthetic-token"},
    )
    with pytest.raises(HarnessCheckpointError):
        await asyncio.to_thread(restore_native_task_checkpoint, altered, task_id)

    mismatched = {**journal, "origin": {**journal["origin"], "task_id": str(uuid4())}}
    with pytest.raises(ValueError, match="Invalid Task run snapshot"):
        await _write(native_run, checkpoint, private_journal=mismatched)
    with pytest.raises(ValueError, match="Invalid Task run snapshot"):
        await _write(native_run, {**checkpoint, "data": {**checkpoint["data"], "task_loop": journal}},
                     private_journal=journal)
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.revision == revision
        assert task.data["_agent_run_checkpoint"] == attempt.data["agent_checkpoint"] == stored
    assert websocket_frames.await_count == 1


@pytest.mark.asyncio
async def test_native_task_checkpoint_merges_and_archives_the_full_revision(native_run, monkeypatch):
    task_id, attempt_id, run, actor = native_run
    recorded = AsyncMock()
    monkeypatch.setattr(websocket, "has_event_interest", lambda *_: True)
    monkeypatch.setattr(websocket, "emit", recorded)
    wakeup = asyncio.Event()
    monkeypatch.setitem(scheduler._activity_events, task_id, wakeup)
    effect = {"receipt": "synthetic receipt" * 2048}
    old_history = {"text": "Préférence"}
    first = _checkpoint(run, old_history, effects=(effect,))
    second = _checkpoint(run, old_history, {"text": "suite"}, effects=(effect, {"result": "effect completed"}))
    result = ExecutionResult(prompt="synthetic\x00prompt", result="checkpoint\x00ready")
    with user_identity_context(actor):
        baseline = await _write(native_run, first)
        assert baseline is not None
        assert wakeup.is_set()
        next_revision = await _write(
            native_run, second, base=(baseline, {"message_history": 1, "effects": 1}), result=result,
        )
    assert next_revision == baseline + 1
    assert recorded.await_count == 2
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.revision == next_revision
        assert task.updated_by == actor.id and task.updated_at is not None
        assert task.lifecycle_timing["state"] == "processing"
        assert task.get_execution_result().result == "checkpointready"
        assert attempt.data["runtime_activity"]["run_id"] == str(run)
        assert task.data["_agent_run_checkpoint"] == attempt.data["agent_checkpoint"] == second
        assert attempt.data["trace"] == "keep"
        # A concurrent Task update replaces the checkpoint and changes a sibling.
        task.data = {**task.data, "_agent_run_checkpoint": _checkpoint(run, {"text": "replaced"}),
                     "parallel": {"source": "working set"}}
    final = _checkpoint(run, *second["data"]["message_history"], {"text\x00": "résultat\x00"}, effects=(effect,))
    await _write(native_run, final, base=(next_revision, {"message_history": 2, "effects": 1}))
    expected = _checkpoint(run, *second["data"]["message_history"], {"text": "résultat"}, effects=(effect,))
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.data["_agent_run_checkpoint"] == attempt.data["agent_checkpoint"] == expected
        assert task.data["parallel"] == {"source": "working set"}
        assert task.data["working_set"]["version"] == 1
        assert task.updated_by == actor.id
        assert recorded.await_args.args[2]["data"]["_agent_run_checkpoint"] == expected


@pytest.mark.asyncio
@pytest.mark.parametrize("change", ["expired", "replaced_lease", "ended_attempt", "amended", "replaced_run"])
async def test_native_task_rejects_stale_checkpoints(native_run, change):
    task_id, attempt_id, run, _ = native_run
    original = _checkpoint(run, {"text": "durable"})
    assert await _write(native_run, original) is not None
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        if change == "expired":
            task.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
        elif change == "replaced_lease":
            task.lease_token = uuid4()
        elif change == "ended_attempt":
            attempt.status = "CANCELLED"
        elif change == "amended":
            task.objective = "<p>Another synthetic objective</p>"
        else:
            task.data = {**task.data, "_agent_run_identity": {"request_run_id": str(uuid4())}}
        await db.flush()
        revision = task.revision
    with pytest.raises(StaleAgentRunError):
        await _write(native_run, _checkpoint(run, {"text": "late write"}))
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.revision == revision
        assert task.data["_agent_run_checkpoint"] == attempt.data["agent_checkpoint"] == original


@pytest.mark.asyncio
@pytest.mark.parametrize("archive_failure", ["exception", "ignored"])
@pytest.mark.parametrize("private", [False, True])
async def test_archive_failure_rolls_back_the_entire_native_checkpoint(native_run, archive_failure, private):
    task_id, attempt_id, run, _ = native_run
    old = _checkpoint(run, {"text": "previous"})
    revision = await _write(native_run, old)
    if archive_failure == "exception":
        trigger_body = "RAISE EXCEPTION 'synthetic attempt archive failure';"
        diagnostic = "synthetic attempt archive failure"
    else:
        trigger_body = "RETURN NULL;"
        diagnostic = "Task attempt update wrote no archive"
    async with get_db_session() as db:
        await db.execute(text(f"""
            CREATE FUNCTION synthetic_archive_failure() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                {trigger_body}
            END;
            $$"""))
        await db.execute(text("""
            CREATE TRIGGER synthetic_archive_failure BEFORE UPDATE ON task_attempts
            FOR EACH ROW EXECUTE FUNCTION synthetic_archive_failure()
        """))
    new, journal = _private(native_run, "synthetic private data") if private else (_checkpoint(run, {"text": "next"}), None)
    with pytest.raises(NativePostgresError, match=diagnostic):
        await _write(native_run, new, result=ExecutionResult(prompt="synthetic", result="not committed"), private_journal=journal)
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.revision == revision and task.execution_result is None
        assert task.data["_agent_run_checkpoint"] == attempt.data["agent_checkpoint"] == old
        await db.execute(text("DROP TRIGGER synthetic_archive_failure ON task_attempts"))
    assert await _write(native_run, new, private_journal=journal) == revision + 1


@pytest.mark.asyncio
async def test_native_delivery_enrolment_is_exclusive_with_concurrent_callbacks(native_run):
    task_id, attempt_id, run, _ = native_run
    adapter = SqlAlchemyAgentTaskAdapter()

    async def start_delivery(receipt):
        return await adapter.persist_agent_run_state(
            task_id, expected_attempt_id=attempt_id, expected_objective=_OBJECTIVE,
            data_patch={"_delivery_receipt": {"status": "started", "arguments": receipt}},
        )

    receipts = [{"destination": "synthetic A"}, {"destination": "synthetic B"}]
    outcomes = await asyncio.gather(*(start_delivery(receipt) for receipt in receipts), return_exceptions=True)
    assert sum(outcome is None for outcome in outcomes) == 1
    assert any(isinstance(outcome, StaleAgentRunError) and "prior delivery" in str(outcome) for outcome in outcomes)
    winning = {"status": "started", "arguments": receipts[outcomes.index(None)]}
    await adapter.persist_agent_run_state(
        task_id, expected_attempt_id=attempt_id, expected_objective=_OBJECTIVE,
        execution_result=ExecutionResult(prompt="synthetic", result="Partial result"),
    )
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.get_execution_result().result == "Partial result"
        assert attempt.data["runtime_activity"]["run_id"] == str(run)
        assert task.data["_delivery_receipt"] == attempt.data["delivery_receipt"] == winning


@pytest.mark.asyncio
async def test_native_activation_and_timeline_fence_the_current_run(native_run):
    task_id, attempt_id, run, actor = native_run
    assert native_run_storage.control_supported()
    adapter = SqlAlchemyAgentTaskAdapter()

    async def activate(run_id):
        async with get_db_session() as db:
            task = await db.get(Task, task_id)
            with user_identity_context(actor):
                admitted = await adapter.activate_agent_run(task, {
                    "request_run_id": str(run_id), "driver_code": "internal",
                })
            assert admitted == attempt_id
            assert task.data["_agent_run_identity"]["request_run_id"] == str(run_id)
            assert task.updated_by == actor.id

    await activate(run)
    async with get_db_session() as db:
        attempt = await db.get(TaskAttempt, attempt_id)
        # Model a populated older archive with an incidental non-object record.
        attempt.data = {**attempt.data, "agent_events": ["invalid"] + [
            {"sequence": idx, "kind": "warning"} for idx in range(1, 1001)
        ]}
    identity = AgentRunIdentityV1(task_id=task_id, attempt_id=attempt_id, run_id=run)
    event = AgentRunEventV1(identity=identity, sequence=1001, kind="tool.completed",
                            message=AIMessage(type="tool", tool_name="synthetic", content="é" * 4100,
                                              tool_arguments={"private": "do not archive"}),
                            payload={"code": "synthetic", "verbose": "x" * 1001, "other": {"nested": True}})
    async with get_db_session() as db:
        async with db.begin_nested() as savepoint:
            await adapter.append_agent_run_event(event)
            assert savepoint.is_active
        await db.rollback()
    await adapter.append_agent_run_event(event)
    await adapter.record_agent_run_activity(task_id, attempt_id, run)
    await activate(run)
    async with get_db_session() as db:
        task, attempt = await db.get(Task, task_id), await db.get(TaskAttempt, attempt_id)
        assert task.data["_agent_run_identity"] == attempt.data["agent_run"]
        assert attempt.data["runtime_activity"]["run_id"] == str(run)
        assert attempt.data["trace"] == "keep"
        events = attempt.data["agent_events"]
        assert len(events) == 1000 and events[0]["sequence"] == 2
        assert [item["sequence"] for item in events[-2:]] == [1000, 1001]
        assert events[-1]["payload"] == {"code": "synthetic"}
        assert events[-1]["message"]["content"] == "é" * 4000
        assert "tool_arguments" not in events[-1]["message"]

    next_run = uuid4()
    await activate(next_run)
    await adapter.append_agent_run_event(event)
    with pytest.raises(StaleAgentRunError):
        await adapter.record_agent_run_activity(task_id, attempt_id, run)
    await adapter.record_agent_run_activity(task_id, attempt_id, next_run)
    async with get_db_session() as db:
        attempt = await db.get(TaskAttempt, attempt_id)
        assert attempt.data["agent_events"] == []
        assert attempt.data["runtime_activity"]["run_id"] == str(next_run)
