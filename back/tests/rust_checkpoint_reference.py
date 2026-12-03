"""Export synthetic checkpoints written by the real Python Task checkpoint path."""

from base64 import b64decode
from copy import deepcopy
from datetime import datetime, timedelta, timezone
import json
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from pydantic_ai.messages import (
    BinaryContent, ImageUrl, ModelRequest, ModelResponse, ThinkingPart, ToolCallPart, UserPromptPart,
)

from app.agent import executor_service, facade
from app.agent.contracts import AgentRunContext, ExecutionResult, ResolvedModel
from app.agent.models import Agent, Title
from app.harness.checkpoint import HarnessRunCheckpoint
from app.task.models import Task, TaskAttempt, TaskStatus


@pytest.mark.asyncio
async def test_emit_rust_checkpoint_reference(db, monkeypatch):
    model = ResolvedModel(id=7, code="synthetic", model_name="synthetic-model",
        label="Synthetic model", requested_effort="standard")
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=model))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))

    token = uuid4()
    title = Title(label="Synthetic", gender="F")
    agent = Agent(code=f"checkpoint-{uuid4().hex}", first_name="Synthetic", last_name="Agent", title=title)
    task = Task(label="Synthetic checkpoint", objective="<p>Save two synthetic records.</p>",
        status=TaskStatus.EXEC, agent=agent, data={}, lease_token=token,
        lease_expires_at=datetime.now(timezone.utc) + timedelta(minutes=5))
    db.add(task)
    await db.flush()
    attempt = TaskAttempt(task_id=task.id, attempt_number=1, phase="DISPATCH", data={},
        status="CLAIMED", worker_id="synthetic", lease_token=token)
    db.add(attempt)
    await db.commit()

    request = await facade.build_run_request(task)
    assert request.attempt_id == attempt.id
    journal = HarnessRunCheckpoint(request)

    async def saved_checkpoint():
        await db.refresh(task, attribute_names=["data"])
        await db.refresh(attempt, attribute_names=["data"])
        checkpoint = task.data[facade.RUN_CHECKPOINT_DATA_KEY]
        assert attempt.data["agent_checkpoint"] == checkpoint
        assert checkpoint["runtime_run_id"] == str(request.run_id)
        return deepcopy(checkpoint)

    call_id = "reused-provider-call"
    tool_name = "file_write"
    first_arguments = {"path": "synthetic-first.txt", "content": "été"}
    second_arguments = {"path": "synthetic-second.txt", "content": "données exactes"}

    def response(number, arguments):
        return ModelResponse(parts=[
            ThinkingPart(content="Synthetic reasoning", id=f"rs-{number}",
                signature=f"synthetic-opaque-{number}", provider_name="openai"),
            ToolCallPart(tool_name, arguments, call_id, id=f"fc-{number}", provider_name="openai"),
        ], provider_response_id=f"resp-{number}", provider_name="openai", run_id=str(request.run_id))

    media_url = "https://example.invalid/synthetic.png"
    media_bytes = b"synthetic-image"
    history = [
        ModelRequest(parts=[UserPromptPart(content="Save two synthetic records")]),
        ModelRequest(parts=[UserPromptPart(content=[
            ImageUrl(url=media_url), BinaryContent(data=media_bytes, media_type="image/png"),
        ])]),
        response(1, first_arguments),
    ]
    first_id = await journal.started(name=tool_name, arguments=first_arguments,
        messages=history, tool_call_id=call_id)
    first_receipt = {"path": first_arguments["path"], "saved": True}
    await journal.completed(effect_id=first_id, name=tool_name, result=first_receipt,
        messages=history, tool_call_id=call_id)

    history = [*journal.restored_messages(), response(2, json.dumps(second_arguments))]
    second_id = await journal.started(name=tool_name, arguments=second_arguments,
        messages=history, tool_call_id=call_id)
    await journal.interrupted(history)
    interrupted = await saved_checkpoint()
    assert not facade.has_resumable_run_checkpoint(task)

    authorization_id = uuid4()
    await journal.waiting_for_authorization(second_id, authorization_id, "synthetic-private-continuation")
    waiting = await saved_checkpoint()
    assert facade.has_resumable_run_checkpoint(task)

    second_receipt = {"path": second_arguments["path"], "saved": True}
    await journal.completed(effect_id=second_id, name=tool_name, result=second_receipt,
        messages=history, tool_call_id=call_id)
    completed = await saved_checkpoint()
    assert facade.has_resumable_run_checkpoint(task)
    saved_media = completed["data"]["message_history"][1]["parts"][0]["content"]
    assert saved_media[0]["url"] == media_url
    assert b64decode(saved_media[1]["data"], validate=True) == media_bytes
    await journal.finish_run(ExecutionResult(prompt="Save two synthetic records", result="Saved both records."))
    terminal = await saved_checkpoint()
    assert terminal["status"] == "completed"

    def expected_effect(number, operation_id, arguments, **action):
        return {"operation_id": operation_id, "tool_name": tool_name, "tool_call_id": call_id,
            "provider_response_id": f"resp-{number}", "provider_item_id": f"fc-{number}",
            "arguments": arguments, **action}

    first = expected_effect(1, first_id, first_arguments, action="reuse_receipt", result=first_receipt)
    pending = expected_effect(2, second_id, second_arguments,
        action="check_authorization", request_id=str(authorization_id))
    second = expected_effect(2, second_id, second_arguments, action="reuse_receipt", result=second_receipt)

    def emit(case, checkpoint, *, effects=None, error=None, history_error=None, run_id=request.run_id):
        expected = {"error": error} if error else {
            "history": checkpoint["data"]["message_history"], "effects": effects,
        }
        expected_history = {"error": history_error} if history_error else {
            "history": checkpoint["data"]["message_history"],
        }
        value = {"case": case, "checkpoint": checkpoint, "expected_run_id": str(run_id),
            "expected": expected, "expected_history": expected_history}
        print(f"\nGALARIS_RUST_REFERENCE={json.dumps(value)}")

    emit("waiting_for_authorization", waiting, effects=[first, pending])
    emit("recorded_receipts", completed, effects=[first, second])
    emit("interrupted_effect", interrupted, error="unsafe_checkpoint")
    marked_safe = {**interrupted, "data": {**interrupted["data"], "resume_safe": True}}
    emit("interrupted_effect_marked_safe", marked_safe, error="unsafe_checkpoint")
    emit("terminal_run", terminal, error="unsafe_checkpoint")
    emit("wrong_runtime_run", completed, error="wrong_run", history_error="wrong_run", run_id=uuid4())
    emit("unknown_envelope", {**completed, "schema_version": 99},
        error="unsupported_envelope", history_error="unsupported_envelope")
    emit("unknown_version", {**completed, "data": {**completed["data"], "version": 99}},
        error="unsupported_version", history_error="unsupported_version")

    tampered = deepcopy(waiting)
    tampered["data"]["effects"][1]["arguments"]["content"] = "modified"
    emit("changed_arguments", tampered, error="unmatched_tool_call")
    tampered = deepcopy(completed)
    tampered["data"]["effects"][1]["result"]["saved"] = False
    emit("changed_receipt", tampered, error="unmatched_receipt")
