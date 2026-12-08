from __future__ import annotations

from uuid import uuid4
from datetime import datetime, timedelta, timezone

import pytest
from sqlalchemy import event, select

from core.database import get_db_session
from core.user import UserModel

from app.agent.contracts import (
    AgentRunEventV1,
    AgentRunIdentityV1,
    ExecutionResult,
    StaleAgentRunError,
    AgentContextCapsule,
    WorkingResource,
)
from app.agent.models import Agent, Title
from app.work.agent_adapter import SqlAlchemyAgentWorkAdapter, authorize_work_tool_dispatch
from app.work.models import NATIVE_TEXT_LEASE_OWNER, Work, WorkAttempt, WorkAttemptStatus, WorkStatus


@pytest.mark.asyncio
@pytest.mark.parametrize("local_changes", [False, True])
@pytest.mark.parametrize("held", [False, True])
async def test_run_admission_preserves_input_committed_while_context_was_prepared(committed_database, local_changes, held):
    token = uuid4()
    async with get_db_session() as db:
        work = Work(label="Synthetic concurrent admission", status=WorkStatus.EXEC,
            lease_token=token, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
            data={"existing": "keep", "obsolete": "remove", "input_request": {"key": "synthetic", "status": "pending"}})
        db.add(work); await db.flush()
        db.add(WorkAttempt(work_id=work.id, attempt_number=1, phase="DISPATCH", status="CLAIMED",
            worker_id="synthetic", lease_token=token))
        identity = work.id

    async with get_db_session() as db:
        preparing = await db.get(Work, identity)
        if local_changes:
            preparing.data = {key: value for key, value in preparing.data.items() if key != "obsolete"} | {"prepared": "keep"}
        async with get_db_session() as reply_db:
            receiving = await reply_db.get(Work, identity)
            receiving.data = {**receiving.data, "input_context": "Synthetic received answer",
                "input_request": {"key": "synthetic", "status": "answered", "response": "Synthetic received answer"}}
            if held:
                from app.work import work_service
                work_service.suspend(receiving, work_service.PAUSE_USER)
        if held:
            with pytest.raises(StaleAgentRunError):
                await SqlAlchemyAgentWorkAdapter().activate_agent_run(preparing,
                    {"request_run_id": str(uuid4()), "driver_code": "internal"})
            await db.rollback()
        else:
            await SqlAlchemyAgentWorkAdapter().activate_agent_run(preparing,
                {"request_run_id": str(uuid4()), "driver_code": "internal"})

    async with get_db_session() as db:
        persisted = await db.get(Work, identity)
        assert persisted.data["input_context"] == "Synthetic received answer"
        assert persisted.data["input_request"]["status"] == "answered"
        assert persisted.data["existing"] == "keep"
        if held:
            assert persisted.paused and persisted.data["pause_reasons"] == ["user"]
            assert "_agent_run_identity" not in persisted.data
        elif local_changes:
            assert persisted.data["prepared"] == "keep" and "obsolete" not in persisted.data


@pytest.mark.asyncio
@pytest.mark.parametrize("success", [True, False])
async def test_finalization_preserves_run_cleanup_and_a_concurrent_input_reply(committed_database, success):
    from dataclasses import replace
    from app.agent import executor_service, facade
    from app.agent.tests.test_driver_testkit import _request

    checkpoint = {"driver_code": "openai_messages", "runtime_run_id": "a" * 64,
        "status": "completed" if success else "interrupted",
        "data": {"version": 1, "run_context": "synthetic-opaque-state"}}
    key = uuid4().hex
    async with get_db_session() as db:
        work = Work(label="Synthetic input continuation", status=WorkStatus.EXEC, data={
            "_agent_run_checkpoint": checkpoint, "_agent_run_identity": {"request_run_id": str(uuid4())},
            "input_request": {"key": key, "status": "pending"}})
        db.add(work); await db.flush()
        identity = work.id

    async with get_db_session() as db:
        work = await db.get(Work, identity)
        result = ExecutionResult(prompt="Synthetic", result="Waiting for an answer", success=success)
        facade._apply_run_result(work, result, replace(_request(), work_id=identity))
        async with get_db_session() as reply_db:
            concurrent = await reply_db.get(Work, identity)
            concurrent.data = {**concurrent.data,
                "input_request": {"key": key, "status": "answered", "response": "synthetic response"},
                "input_context": "synthetic response"}
        await executor_service._update_work_after_execution(work, result, base_cost=0)

    async with get_db_session() as db:
        work = await db.get(Work, identity)
        assert work.status == WorkStatus.DISPATCH and not work.paused
        assert work.data["input_request"]["status"] == "delivered"
        assert work.data["input_context"] == "synthetic response"
        assert "_agent_run_identity" not in work.data
        if success:
            assert "_agent_run_checkpoint" not in work.data
        else:
            assert work.data["_agent_run_checkpoint"] == checkpoint


@pytest.mark.asyncio
@pytest.mark.parametrize("success", [True, False])
async def test_authorization_wait_survives_checkpoint_and_releases_claim(committed_database, success):
    """A driver's authorization UUIDs must survive real JSONB persistence."""
    from app.agent import executor_service
    from app.work import scheduler, work_service

    token = uuid4()
    authorization_ids = [uuid4(), uuid4()]
    checkpoint = {"runtime_run_id": "synthetic-authorization-run", "resume_safe": True}
    result = ExecutionResult(
        prompt="<p>Perform the authorized action.</p>",
        result="Waiting for approval",
        success=False,
        schema_version="galaris.execution-result/v2",
        disposition="waiting_for_authorization",
        authorization_requests=authorization_ids,
        metadata={"runtime_run_id": checkpoint["runtime_run_id"]},
    )
    async with get_db_session() as db:
        work = Work(
            label="Synthetic authorization wait", objective=result.prompt,
            status=WorkStatus.EXEC, cost=0.25,
            lease_token=token,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
            data={"existing": "keep"},
        )
        db.add(work)
        await db.flush()
        attempt = WorkAttempt(
            work_id=work.id, attempt_number=1, phase="DISPATCH",
            status=WorkAttemptStatus.CLAIMED.value, worker_id="test-worker",
            lease_token=token, data={"base_cost": 0.25},
        )
        db.add(attempt)
        await db.flush()
        work_id, attempt_id = work.id, attempt.id

    await SqlAlchemyAgentWorkAdapter().persist_agent_run_state(
        work_id, expected_objective=result.prompt, expected_attempt_id=attempt_id,
        data_patch={"_agent_run_checkpoint": checkpoint}, execution_result=result,
    )
    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        assert work.get_execution_result() == result
        await executor_service._update_work_after_execution(work, result, base_cost=0.25)

    await scheduler._complete_claim(work_id, WorkStatus.DISPATCH, token)

    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        attempt = await db.get(WorkAttempt, attempt_id)
        # An approval wait releases transient EXEC into the resumable phase.
        assert work.status == WorkStatus.DISPATCH
        assert work_service.is_paused_for(work, work_service.PAUSE_APPROVAL)
        assert work.execution_result["authorization_requests"] == [str(value) for value in authorization_ids]
        assert work.get_execution_result() == result
        assert work.data["authorization_requests"] == [str(value) for value in authorization_ids]
        assert work.data["_agent_run_checkpoint"] == checkpoint
        assert work.data["existing"] == "keep"
        assert attempt.data["agent_checkpoint"] == checkpoint
        assert attempt.status == WorkAttemptStatus.WAITING_APPROVAL.value
        assert attempt.finished_at is not None
        assert attempt.error is None
        assert work.lease_token is None
        assert work.lease_expires_at is None
        assert work.next_attempt_at is None
        assert work.consecutive_failures == 0

    # A resumed outcome replaces the current wait, while its original attempt
    # remains an immutable historical record of that wait.
    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        work_service.release(work, work_service.PAUSE_APPROVAL)
        await executor_service._update_work_status(work, executor_service.WorkPhase.EXEC)
        await executor_service._update_work_after_execution(work, ExecutionResult(
            prompt=result.prompt, result="Synthetic resumed outcome", success=success,
            schema_version="galaris.execution-result/v2",
        ), base_cost=work.cost)
    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        attempt = await db.get(WorkAttempt, attempt_id)
        assert work.status == (WorkStatus.SUCCESS if success else WorkStatus.ERROR)
        assert "authorization_requests" not in work.data
        assert work.data["existing"] == "keep"
        assert attempt.status == WorkAttemptStatus.WAITING_APPROVAL.value
        assert attempt.data["agent_checkpoint"] == checkpoint


@pytest.mark.asyncio
async def test_model_activity_without_visible_output_refreshes_only_current_run(committed_database):
    from app.work.activity_snapshot import activity_snapshots

    lease, run_id = uuid4(), uuid4()
    old = datetime.now(timezone.utc) - timedelta(minutes=10)
    identity = {"request_run_id": str(run_id)}
    partial = ExecutionResult(prompt="Synthetic work", messages=[], result="Keep this result")
    async with get_db_session() as db:
        work = Work(label="Synthetic argument generation", objective="<p>Prepare a report.</p>",
            status=WorkStatus.EXEC, lease_token=lease,
            lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
            data={"_agent_run_identity": identity})
        work.set_execution_result(partial)
        db.add(work)
        await db.flush()
        attempt = WorkAttempt(work_id=work.id, attempt_number=1, phase="EXEC", status="CLAIMED",
            worker_id="synthetic-worker", lease_token=lease, started_at=old,
            data={"agent_run": identity, "effect_checkpoint": {"receipt": "synthetic-saved"}})
        db.add(attempt)
        await db.flush()
        work_id, attempt_id, revision = work.id, attempt.id, work.revision

    adapter = SqlAlchemyAgentWorkAdapter()
    await adapter.record_agent_run_activity(work_id, attempt_id, run_id)
    async with get_db_session() as db:
        work = await db.get(Work, work_id)
        attempt = await db.get(WorkAttempt, attempt_id)
        snapshot = (await activity_snapshots([work]))[0]
        assert snapshot.last_activity_at > old
        assert snapshot.live is None  # Generated arguments are not an executed tool.
        assert work.get_execution_result() == partial
        assert work.revision == revision
        assert attempt.data["effect_checkpoint"] == {"receipt": "synthetic-saved"}
        work.data = {"_agent_run_identity": {"request_run_id": str(uuid4())}}
        await db.flush()
        assert (await activity_snapshots([work]))[0].last_activity_at == old
    with pytest.raises(StaleAgentRunError):
        await adapter.record_agent_run_activity(work_id, attempt_id, run_id)


@pytest.mark.asyncio
@pytest.mark.parametrize("operation", ["checkpoint", "progress", "event", "activate", "resource", "capsule", "finalize", "force_terminate"])
async def test_run_writes_do_not_wait_for_uncommitted_llm_trace(
    committed_database, monkeypatch, operation,
) -> None:
    """A trace's foreign keys must not block the run waiting for its checkpoint."""
    from app.llm.models import LLMCall

    engine = committed_database.kw["bind"].sync_engine

    def bound_lock_wait(connection):
        connection.exec_driver_sql("SET LOCAL lock_timeout = '300ms'")

    event.listen(engine, "begin", bound_lock_wait)
    try:
        token, run_id = uuid4(), uuid4()
        async with get_db_session() as db:
            work = Work(label="Concurrent trace", objective="<p>Continue safely</p>",
                status=WorkStatus.EXEC, lease_token=token,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
                data={"existing": "keep"})
            db.add(work)
            await db.flush()
            attempt = WorkAttempt(work_id=work.id, attempt_number=1, phase="DISPATCH",
                status="CLAIMED", worker_id="test-worker", lease_token=token, data={})
            db.add(attempt)
            await db.flush()
            work_id, attempt_id = work.id, attempt.id

        adapter = SqlAlchemyAgentWorkAdapter()
        async with get_db_session() as trace_db:
            call = LLMCall(work_id=work_id, work_attempt_id=attempt_id)
            trace_db.add(call)
            await trace_db.flush()
            # Hold the actual FK locks until the run write returns, as happens when
            # an inference or tool is waiting for durable progress before committing.
            async with get_db_session() as writer_db:
                current = await writer_db.get(Work, work_id)
                if operation in {"checkpoint", "progress"}:
                    await adapter.persist_agent_run_state(work_id,
                        expected_objective="<p>Continue safely</p>",
                        expected_attempt_id=attempt_id,
                        data_patch={"_agent_run_checkpoint": {"status": "running"}},
                        execution_result=ExecutionResult(prompt="run", result="partial")
                        if operation == "progress" else None)
                elif operation == "event":
                    await adapter.append_agent_run_event(AgentRunEventV1(
                        identity=AgentRunIdentityV1(work_id=work_id,
                            attempt_id=attempt_id, run_id=run_id),
                        sequence=1, kind="run.started"))
                elif operation == "activate":
                    assert await adapter.activate_agent_run(current,
                        {"request_run_id": str(run_id), "driver_code": "internal"}) == attempt_id
                elif operation == "resource":
                    await adapter.upsert_working_resource(work_id, WorkingResource(
                        resource_type="artifact", role="source",
                        reference="https://example.test/source"))
                elif operation == "finalize":
                    from app.agent import executor_service
                    await executor_service._update_work_after_execution(current,
                        ExecutionResult(prompt="run", result="Synthetic result"), base_cost=0)
                elif operation == "force_terminate":
                    from app import agent as agent_domain
                    from app.work import work_service
                    from unittest.mock import AsyncMock

                    monkeypatch.setattr(agent_domain, "handle_terminal_work", AsyncMock())
                    monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
                    await work_service.force_terminate(work_id, current.revision)
                else:
                    await adapter.freeze_context_capsule(current, AgentContextCapsule(
                        contact_memory_item_id=uuid4(), rendered="Synthetic context"))
            assert trace_db.in_transaction()

        async with get_db_session() as db:
            persisted = await db.get(Work, work_id)
            recorded = await db.get(WorkAttempt, attempt_id)
            assert await db.get(LLMCall, call.id) is not None
            assert persisted.data["existing"] == "keep"
            if operation in {"checkpoint", "progress"}:
                assert recorded.data["agent_checkpoint"] == {"status": "running"}
                if operation == "progress":
                    assert persisted.get_execution_result().result == "partial"
            elif operation == "event":
                assert recorded.data["agent_events"][0]["kind"] == "run.started"
            elif operation == "activate":
                assert recorded.data["agent_run"]["request_run_id"] == str(run_id)
            elif operation == "resource":
                assert (await adapter.get_working_set(work_id)).active("source")
            elif operation == "finalize":
                assert persisted.status == WorkStatus.SUCCESS
                assert persisted.get_execution_result().result == "Synthetic result"
            elif operation == "force_terminate":
                assert persisted.status == WorkStatus.ERROR
                assert persisted.lease_token is None
                assert recorded.status == WorkAttemptStatus.CANCELLED.value
            else:
                assert (await adapter.get_context_capsule(persisted)).rendered == "Synthetic context"
    finally:
        event.remove(engine, "begin", bound_lock_wait)


@pytest.mark.asyncio
@pytest.mark.parametrize("superseded", ["lease", "expired", "terminal", "force_terminated"])
async def test_checkpoint_is_archived_and_late_attempt_cannot_overwrite_it(db, monkeypatch, superseded):
    from core import websocket
    from unittest.mock import AsyncMock
    updates = AsyncMock()
    if superseded == "terminal":
        monkeypatch.setattr(websocket, "has_event_interest", lambda *_: True)
        monkeypatch.setattr(websocket, "emit", updates)
    token = uuid4()
    work = Work(id=uuid4(), label="Fenced checkpoint", objective="<p>Once</p>",
                status=WorkStatus.EXEC, lease_token=token,
                lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5), data={})
    attempt = WorkAttempt(work_id=work.id, attempt_number=1, phase="DISPATCH", status="CLAIMED",
                          worker_id="first", lease_token=token, data={})
    db.add_all([work, attempt])
    await db.commit()
    adapter = SqlAlchemyAgentWorkAdapter()
    large_receipt = "synthetic-receipt" * 1024
    checkpoint = {"data": {"effects": [{"operation_id": str(uuid4()), "receipt": large_receipt}]}}
    full_payloads = []

    def inspect_update(_conn, _cursor, statement, parameters, _context, _many):
        if statement.startswith("UPDATE work SET"):
            full_payloads.append(large_receipt in repr(parameters))

    engine = db.bind.sync_engine
    event.listen(engine, "before_cursor_execute", inspect_update)
    try:
        revision = await adapter.persist_agent_run_state(work.id, expected_objective="<p>Once</p>",
            expected_attempt_id=attempt.id, data_patch={"_agent_run_checkpoint": checkpoint})
        checkpoint = {"data": {"effects": [*checkpoint["data"]["effects"], {"status": "completed"}]}}
        assert revision is not None
        revision = await adapter.persist_agent_run_state(work.id, expected_objective="<p>Once</p>",
            expected_attempt_id=attempt.id, data_patch={"_agent_run_checkpoint": checkpoint},
            checkpoint_base=(revision, {"effects": 1}))
        assert full_payloads == [True, False]
        # A different writer replaces the stored checkpoint and another work item field.
        # The previous revision must not be used to splice into the new journal.
        await db.refresh(work)
        work.data = {"sibling": "retained", "_agent_run_checkpoint": {"data": {"effects": []}}}
        await db.commit()
        assert revision is not None
        await adapter.persist_agent_run_state(work.id, expected_objective="<p>Once</p>",
            expected_attempt_id=attempt.id, data_patch={"_agent_run_checkpoint": checkpoint},
            checkpoint_base=(revision, {"effects": 1}))
        assert full_payloads[-1]
    finally:
        event.remove(engine, "before_cursor_execute", inspect_update)
    await db.refresh(work)
    await db.refresh(attempt)
    assert attempt.data["agent_checkpoint"] == checkpoint
    assert work.data["_agent_run_checkpoint"] == checkpoint
    assert work.data["sibling"] == "retained"
    if superseded == "terminal":
        assert updates.await_args.args[2]["data"]["_agent_run_checkpoint"] == checkpoint
    if superseded == "lease":
        work.lease_token = uuid4()
    elif superseded == "expired":
        work.lease_expires_at = datetime.now(timezone.utc) - timedelta(seconds=1)
    elif superseded == "force_terminated":
        from app import agent as agent_domain
        from app.work import work_service
        from unittest.mock import AsyncMock

        monkeypatch.setattr(agent_domain, "handle_terminal_work", AsyncMock())
        monkeypatch.setattr(work_service.websocket, "emit", AsyncMock())
        await work_service.force_terminate(work.id, work.revision)
    else:
        attempt.status = "SUCCEEDED"
    await db.commit()
    with pytest.raises(StaleAgentRunError):
        await adapter.persist_agent_run_state(work.id, expected_objective="<p>Once</p>",
            expected_attempt_id=attempt.id, data_patch={"_agent_run_checkpoint": {"data": {"effects": []}}})
    await db.refresh(work)
    await db.refresh(attempt)
    assert work.data["_agent_run_checkpoint"] == checkpoint
    assert attempt.data["agent_checkpoint"] == checkpoint


@pytest.mark.asyncio
async def test_agent_run_identity_and_semantic_events_are_bound_to_attempt(db) -> None:
    work_id = uuid4()
    lease_token = uuid4()
    title = Title(label="Synthetic trace", gender="X")
    owner = UserModel(email=f"trace-{uuid4().hex}@example.test", hashed_password="unused")
    db.add_all([title, owner])
    await db.flush()
    agent = Agent(
        code=f"trace-{uuid4().hex}", first_name="Synthetic", last_name="Trace",
        title_id=title.id, user_id=owner.id,
    )
    db.add(agent)
    await db.flush()
    attempt = WorkAttempt(
        work_id=work_id,
        attempt_number=1,
        phase=WorkStatus.DISPATCH.value,
        status=WorkAttemptStatus.CLAIMED.value,
        worker_id="test-worker",
        lease_token=lease_token,
        data={"base_cost": 0.0},
    )
    work = Work(
        id=work_id,
        label="trace",
        objective="Trace this run",
        status=WorkStatus.EXEC,
        agent_id=agent.id,
        effort="standard",
        lease_token=lease_token,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
        data={},
    )
    db.add_all([work, attempt])
    await db.flush()
    run_id = uuid4()
    adapter = SqlAlchemyAgentWorkAdapter()

    attempt_id = await adapter.activate_agent_run(
        work,
        {
            "request_run_id": str(run_id),
            "driver_code": "internal",
            "target_ref": "agent:3:driver:internal",
        },
    )

    assert attempt_id == attempt.id
    assert work.data is not None
    assert work.data["_agent_run_identity"]["attempt_id"] == str(attempt.id)
    await adapter.append_agent_run_event(
        AgentRunEventV1(
            identity=AgentRunIdentityV1(
                work_id=work.id,
                attempt_id=attempt.id,
                run_id=run_id,
            ),
            sequence=1,
            kind="run.completed",
            result=ExecutionResult(prompt="p", result="done"),
        ),
    )

    await db.refresh(attempt)
    persisted = await db.scalar(select(WorkAttempt).where(WorkAttempt.id == attempt.id))
    assert persisted is not None
    assert persisted.data is not None
    assert persisted.data["agent_run"]["request_run_id"] == str(run_id)
    assert [event["kind"] for event in persisted.data["agent_events"]] == [
        "run.completed"
    ]
    terminal = persisted.data["agent_events"][0]["result"]
    assert terminal["result"] == "done"
    assert "prompt" not in terminal
    assert "messages" not in terminal

    await authorize_work_tool_dispatch(work.id, attempt.id, agent.id, run_id=run_id)
    work.lease_owner = NATIVE_TEXT_LEASE_OWNER
    attempt.worker_id = NATIVE_TEXT_LEASE_OWNER
    await db.flush()
    with pytest.raises(PermissionError, match="attempt is no longer active"):
        await authorize_work_tool_dispatch(work.id, attempt.id, agent.id, run_id=run_id)


@pytest.mark.asyncio
@pytest.mark.parametrize("caller_rolled_back", [False, True], ids=["savepoint", "rolled-back-caller"])
async def test_semantic_event_is_persisted_independently(db, caller_rolled_back) -> None:
    work_id = uuid4()
    lease_token = uuid4()
    attempt = WorkAttempt(
        work_id=work_id,
        attempt_number=1,
        phase=WorkStatus.DISPATCH.value,
        status=WorkAttemptStatus.CLAIMED.value,
        worker_id="test-worker",
        lease_token=lease_token,
        data={"base_cost": 0.0},
    )
    work = Work(
        id=work_id,
        label="trace",
        objective="Preserve the caller transaction",
        status=WorkStatus.DISPATCH,
        effort="standard",
        lease_token=lease_token,
        data={},
    )
    db.add_all([work, attempt])
    await db.commit()
    adapter = SqlAlchemyAgentWorkAdapter()
    attempt_id = attempt.id
    failure = AgentRunEventV1(
        identity=AgentRunIdentityV1(work_id=work_id, attempt_id=attempt_id, run_id=uuid4()),
        sequence=1,
        kind="run.failed",
        result=ExecutionResult(prompt="Synthetic", result="Synthetic synchronization failure", success=False),
    )

    if caller_rolled_back:
        # Managed skill synchronization can roll back after run.started, expiring
        # the caller's Work object before the driver publishes run.failed.
        await db.refresh(work)
        await db.rollback()
        await adapter.append_agent_run_event(failure)
    else:
        async with db.begin_nested() as savepoint:
            await adapter.append_agent_run_event(failure)
            assert savepoint.is_active
            assert await db.scalar(select(Work.id).where(Work.id == work_id)) == work_id

    async with get_db_session() as reader:
        persisted = await reader.get(WorkAttempt, attempt_id)
        assert persisted is not None
        [event] = persisted.data["agent_events"]
        assert event["identity"]["attempt_id"] == str(attempt_id)
        assert event["kind"] == "run.failed"
        assert event["result"]["result"] == "Synthetic synchronization failure"


@pytest.mark.asyncio
@pytest.mark.parametrize("paused", [False, True])
async def test_run_checkpoint_does_not_close_caller_savepoint(db, paused) -> None:
    work = Work(
        id=uuid4(),
        label="checkpoint",
        objective="Keep parallel work durable",
        status=WorkStatus.EXEC,
        effort="high",
        paused=paused,
        data={"working_set": {"version": 1, "resources": []}, "pause_reasons": ["user"] if paused else []},
    )
    db.add(work)
    await db.commit()

    adapter = SqlAlchemyAgentWorkAdapter()
    result = ExecutionResult(prompt="research", tools_used=["search_web"])
    async with db.begin_nested() as savepoint:
        await adapter.persist_agent_run_state(
            work.id,
            expected_objective="<p>Keep parallel work durable</p>",
            data_patch={
                "_agent_run_checkpoint": {
                    "status": "running",
                    "data": {"resume_safe": True},
                }
            },
            execution_result=result,
        )

        assert savepoint.is_active
        assert await db.scalar(select(Work.id).where(Work.id == work.id)) == work.id

    await db.refresh(work)
    assert work.data is not None
    assert work.data["working_set"]["version"] == 1
    if paused:
        assert work.paused and work.lifecycle_timing["state"] == "user_pause"
    assert work.data["_agent_run_checkpoint"]["status"] == "running"
    assert work.get_execution_result() is not None
    assert work.get_execution_result().tools_used == ["search_web"]


@pytest.mark.asyncio
async def test_agent_run_state_strips_postgresql_incompatible_nuls(db) -> None:
    work = Work(
        id=uuid4(),
        label="checkpoint with NUL",
        objective="Persist external output safely",
        status=WorkStatus.EXEC,
        effort="standard",
        data={"existing": "keep\x00me"},
    )
    db.add(work)
    await db.commit()

    adapter = SqlAlchemyAgentWorkAdapter()
    await adapter.persist_agent_run_state(
        work.id,
        expected_objective="<p>Persist external output safely</p>",
        data_patch={"checkpoint": {"tool_output": "binary\x00text"}},
        execution_result=ExecutionResult(
            prompt="inspect\x00work",
            result="done\x00safely",
        ),
    )

    await db.refresh(work)
    assert work.data == {
        "existing": "keepme",
        "checkpoint": {"tool_output": "binarytext"},
    }
    result = work.get_execution_result()
    assert result is not None
    assert result.prompt == "inspectwork"
    assert result.result == "donesafely"
