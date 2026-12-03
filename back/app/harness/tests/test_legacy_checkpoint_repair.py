"""Use the packaged Rust repair codec on checkpoints from historical SDK runs."""

from dataclasses import replace
from datetime import datetime, timedelta, timezone
from importlib.util import find_spec
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.agent import HarnessCheckpointError
from app.agent.contracts import (
    AgentRunCheckpoint, AgentRunControl, AgentRunRequest, AgentSnapshot, ExecutionResult, ResolvedModel,
)
from app.harness.checkpoint import HarnessRunCheckpoint, ToolOutcomeUnknownError
from app.harness.checkpoint_policy import InternalCheckpointPolicy
from app.harness.driver import create_driver
from core.native_runtime import RuntimeFeature, runtime_binary


pytestmark = pytest.mark.skipif(
    find_spec("pydantic_ai") is not None,
    reason="Requires the SDK-free backend qualification environment.",
)


def _call(digit: int, name: str, arguments: dict[str, object]) -> dict[str, object]:
    return {
        "kind": "response", "run_id": "archived-model-run",
        "timestamp": f"2026-01-02T03:04:0{digit}Z", "provider_response_id": f"response-{digit}",
        "parts": [
            {"part_kind": "thinking", "signature": "opaque+signature="},
            {"part_kind": "provider-defined", "details": {"preserve": [None, "été"]}},
            {"part_kind": "tool-call", "tool_name": name, "tool_call_id": "reused-id", "args": arguments},
        ],
    }


def _request(checkpoint: AgentRunCheckpoint, save: AsyncMock) -> AgentRunRequest:
    return AgentRunRequest(
        run_id=uuid4(), task_id=None, driver_code="internal", effort="standard", objective="Inspect synthetic report",
        agent=AgentSnapshot(id=3, code="test", first_name="Test", last_name="Agent", driver_code="internal"),
        model=ResolvedModel(id=7, code="test", model_name="provider/model", label="Test", requested_effort="standard"),
        control=AgentRunControl(save_checkpoint=save), resume_checkpoint=checkpoint,
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("version", range(1, 6))
async def test_repairs_rejection_and_interrupted_read_without_rewriting_provider_state(version: int) -> None:
    assert runtime_binary(RuntimeFeature.INTERNAL_CHECKPOINT_REPAIR) is not None
    before_call = _call(5, "sample_write", {})
    validation = {
        "kind": "request", "parts": [
            {"part_kind": "retry-prompt", "tool_name": "sample_write", "tool_call_id": "reused-id",
             "content": [{"type": "missing", "loc": ["name"], "msg": "required", "input": {}}]},
        ],
    }
    read_call = _call(6, "sample_read", {"page": 2})
    media = {
        "part_kind": "user-prompt",
        "content": [{"kind": "image-url", "url": "https://example.invalid/synthetic.png"}],
    }
    source = AgentRunCheckpoint(driver_code="internal", runtime_run_id="archived-task", status="interrupted", data={
        "version": version, "resume_safe": False,
        "message_history": [before_call, validation, read_call, {"kind": "request", "parts": [media]}],
        "effects": [
            {"id": "write-operation", "tool_name": "sample_write", "tool_call_id": "reused-id",
             "status": "outcome_unknown", "arguments": {}, "effect_policy": "non_idempotent",
             "started_at": "2026-01-02T03:04:05.001+00:00"},
            {"id": "read-operation", "tool_name": "sample_read", "tool_call_id": "reused-id",
             "status": "started", "arguments": {"page": 2}, "effect_policy": "read",
             "started_at": "2026-01-02T03:04:06.001+00:00"},
        ],
    })
    policy = InternalCheckpointPolicy()
    assert policy.assess(source).state == "reconcile"
    assert policy.rebase(source) is None
    save = AsyncMock()
    journal = HarnessRunCheckpoint(_request(source, save))
    await journal.prepare_resume()

    save.assert_awaited_once()
    stored = save.await_args.args[0]
    assert stored.data["resume_safe"] is True
    assert policy.assess(stored).state == "safe"
    first, second = stored.data["effects"]
    assert first["status"] == "failed" and first["outcome"] == "rejected"
    assert second["status"] == "interrupted"
    assert stored.data["message_history"][:3] == [before_call, validation, read_call]
    source_part, read_return = stored.data["message_history"][3]["parts"]
    assert source_part == media
    assert read_return["content"]["status"] == "interrupted"
    assert read_return["tool_name"] == "sample_read"


@pytest.mark.asyncio
async def test_old_rejection_does_not_authorize_later_unknown_mutation() -> None:
    assert runtime_binary(RuntimeFeature.INTERNAL_CHECKPOINT_REPAIR) is not None
    history = [
        _call(5, "sample_write", {}),
        {"kind": "request", "parts": [
            {"part_kind": "tool-return", "outcome": "retried", "tool_name": "sample_write",
             "tool_call_id": "reused-id",
             "content": [{"type": "missing", "loc": ["value"], "msg": "required", "input": {}}]},
        ]},
        _call(6, "sample_write", {"value": "new"}),
    ]
    source = AgentRunCheckpoint(driver_code="internal", runtime_run_id="archived-task", status="interrupted", data={
        "version": 4, "resume_safe": False, "message_history": history,
        "effects": [
            {"id": "uncertain-operation", "policy_version": 5, "status": "started", "tool_name": "sample_write",
             "tool_call_id": "reused-id", "arguments": {"value": "new"}, "effect_policy": "non_idempotent",
             "started_at": "2026-01-02T03:04:06.001+00:00"},
        ],
    })
    assert InternalCheckpointPolicy().assess(source).state == "unsafe"
    save = AsyncMock()
    journal = HarnessRunCheckpoint(_request(source, save))
    with pytest.raises(ToolOutcomeUnknownError, match="outcome is unknown"):
        await journal.prepare_resume()
    save.assert_awaited_once()
    stored = save.await_args.args[0]
    assert stored.data["resume_safe"] is False
    assert stored.data["message_history"] == history
    assert stored.data["effects"][0]["status"] == "outcome_unknown"


@pytest.mark.asyncio
async def test_proven_pre_dispatch_rejection_does_not_request_a_remote_receipt() -> None:
    arguments = {"path": "document://"}
    identifier = str(uuid4())
    source = AgentRunCheckpoint(driver_code="internal", runtime_run_id="archived-task", status="interrupted", data={
        "version": 5, "resume_safe": False, "resume_reconcilable": True,
        "message_history": [
            _call(5, "file_create", arguments),
            {"kind": "request", "parts": [
                {"part_kind": "tool-return", "outcome": "retried", "tool_name": "file_create",
                 "tool_call_id": "reused-id",
                 "content": [{"type": "missing", "loc": ["name"], "msg": "required", "input": arguments}]},
            ]},
        ],
        "effects": [
            {"id": identifier, "operation_id": identifier, "status": "outcome_unknown", "tool_name": "file_create",
             "tool_call_id": "reused-id", "arguments": arguments, "effect_policy": "non_idempotent",
             "started_at": "2026-01-02T03:04:05.001+00:00", "native_document_creation": True},
        ],
    })
    save = AsyncMock()
    recover = AsyncMock(side_effect=AssertionError("Pre-dispatch rejection has no remote receipt."))
    journal = HarnessRunCheckpoint(_request(source, save), recover_effect=recover)
    await journal.prepare_resume()
    recover.assert_not_awaited()
    save.assert_awaited_once()
    assert save.await_args.args[0].data["effects"][0]["outcome"] == "rejected"


@pytest.mark.asyncio
async def test_returns_archived_terminal_result_without_loading_the_legacy_executor() -> None:
    run_id = uuid4()
    result = ExecutionResult(prompt="Inspect the report.", result="The synthetic report is ready.")
    source = AgentRunCheckpoint(
        driver_code="internal", status="completed", runtime_run_id=str(run_id),
        result=result, data={"version": 2, "resume_safe": True, "effects": []},
    )
    save = AsyncMock()
    request = replace(_request(source, save), run_id=run_id, task_id=uuid4(), attempt_id=uuid4())
    driver = create_driver()
    assert await driver.run(request) == result
    events = [event async for event in driver.stream(request)]
    assert len(events) == 1 and events[0].result == result
    assert events[0].result is not result
    with pytest.raises(HarnessCheckpointError, match="does not permit recovery"):
        await driver.run(replace(request, run_id=uuid4()))
    save.assert_not_awaited()


@pytest.mark.asyncio
async def test_task_admits_and_persists_repair_under_the_original_attempt(db, monkeypatch) -> None:
    from app.agent import executor_service, facade
    from app.agent.contracts import AgentRunContext
    from app.agent.models import Agent, Title
    from app.task.models import Task, TaskAttempt, TaskStatus

    model = ResolvedModel(
        id=7, code="synthetic", model_name="synthetic-model", label="Synthetic", requested_effort="standard",
    )
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=model))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    token = uuid4()
    agent = Agent(
        code=f"checkpoint-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
        title=Title(label="Synthetic", gender="F"), agent_driver="internal",
    )
    task = Task(
        label="Historical repair", objective="<p>Inspect a synthetic report.</p>", status=TaskStatus.EXEC,
        agent=agent, data={}, lease_token=token, lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5),
    )
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(
        task_id=task.id, attempt_number=1, phase="DISPATCH", data={},
        status="CLAIMED", worker_id="synthetic", lease_token=token,
    )
    db.add(attempt)
    await db.commit()
    request = await facade.build_run_request(task)
    assert request.driver_code == "internal" and request.attempt_id == attempt.id
    assert request.save_checkpoint is not None
    history = [
        _call(5, "sample_write", {}),
        {"kind": "request", "parts": [
            {"part_kind": "retry-prompt", "tool_name": "sample_write", "tool_call_id": "reused-id",
             "content": [{"type": "missing", "loc": ["name"], "msg": "required", "input": {}}]},
        ]},
    ]
    await request.save_checkpoint(AgentRunCheckpoint(
        driver_code="internal", status="interrupted", runtime_run_id=str(request.run_id), data={
            "version": 4, "resume_safe": False, "message_history": history,
            "effects": [
                {"id": "recorded-operation", "status": "outcome_unknown", "tool_name": "sample_write",
                 "tool_call_id": "reused-id", "arguments": {}, "effect_policy": "non_idempotent",
                 "started_at": "2026-01-02T03:04:05.001+00:00"},
            ],
        },
    ))
    await db.refresh(task, attribute_names=["data"])
    assert facade.has_resumable_run_checkpoint(task)
    resumed = await facade.build_run_request(task)
    assert resumed.run_id == request.run_id and resumed.attempt_id == attempt.id
    await HarnessRunCheckpoint(resumed).prepare_resume()
    await db.refresh(task, attribute_names=["data"])
    await db.refresh(attempt, attribute_names=["data"])
    repaired = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
    assert attempt.data["agent_checkpoint"] == repaired
    assert repaired["runtime_run_id"] == str(request.run_id)
    assert repaired["data"]["effects"][0]["outcome"] == "rejected"
    assert repaired["data"]["resume_safe"] is True
    assert repaired["data"]["message_history"] == history
