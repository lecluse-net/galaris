from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.agent import executor_service
from app.agent.contracts import (
    AIMessage,
    AgentUsage,
    ExecutionResult,
    WorkingResource,
    WorkingSet,
)
from app.work.models import Work, WorkStatus


@pytest.mark.asyncio
@pytest.mark.parametrize("entrypoint", ["run", "stream"])
async def test_driver_rollback_preserves_failure_and_clears_active_run(db, monkeypatch, entrypoint):
    from app.agent import active_run
    from app.agent.models import Agent, Title

    title = Title(label="Mx", gender="N")
    db.add(title)
    await db.flush()
    agent = Agent(code=f"synthetic-rollback-{uuid4().hex[:8]}", first_name="Synthetic", last_name="Agent", title_id=title.id)
    db.add(agent)
    await db.flush()
    agent_id = agent.id
    work = Work(id=uuid4(), label="Synthetic preparation failure", agent_id=agent_id,
        status=WorkStatus.DISPATCH, ai=True, cost=0.0)
    db.add(work)
    await db.commit()
    work_id = work.id
    failure = RuntimeError("Synthetic skill preparation failed")

    async def fail_after_rollback(_work):
        assert active_run.get_current_work(agent_id) == work_id
        await db.rollback()
        raise failure

    async def fail_stream(_work):
        await fail_after_rollback(_work)
        yield AIMessage(type="text", content="Unreachable")

    monkeypatch.setattr(executor_service, "_run_delivery_recovery", AsyncMock(return_value=None))
    monkeypatch.setattr(executor_service, "run_work", fail_after_rollback)
    monkeypatch.setattr(executor_service, "stream_work", fail_stream)
    with pytest.raises(RuntimeError, match="Synthetic skill preparation failed") as caught:
        if entrypoint == "run":
            await executor_service.run(work)
        else:
            async for _message in executor_service.stream(work):
                pass
    assert caught.value is failure
    assert active_run.get_current_work(agent_id) is None


def test_last_sent_response_prefers_the_terminal_result_over_progress() -> None:
    result = ExecutionResult(
        prompt="Implement the fix.",
        result="The fix is complete and pushed.",
        messages=[
            AIMessage(
                type="tool",
                tool_name="messenger_room_send_message",
                tool_arguments={"room_id": "room-1", "message": "I am starting."},
                content="Message sent.",
            )
        ],
    )

    assert (
        executor_service._last_sent_response(result)  # pyright: ignore[reportPrivateUsage]
        == "The fix is complete and pushed."
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("evidence,expected", [
    ("matching", True), ("legacy", False), ("other_file", False),
    ("other_destination", False), ("other_room", False), ("other_work", False),
])
async def test_empty_output_is_recovered_only_after_current_work_delivery(
    monkeypatch: pytest.MonkeyPatch,
    evidence: str,
    expected: bool,
) -> None:
    work_id = uuid4()
    tool_name = "console_exec" if evidence == "legacy" else "messenger_room_send_file"
    result = ExecutionResult(
        prompt="Send the audio file.",
        result="UnexpectedModelBehavior: Exceeded maximum output retries (2)",
        success=False,
        messages=[
            AIMessage(
                type="tool",
                tool_name=tool_name,
                content="File sent.",
            ),
            AIMessage(
                type="text",
                content="UnexpectedModelBehavior: Exceeded maximum output retries (2)",
                success=False,
            )
        ],
    )
    monkeypatch.setattr(
        executor_service.work_port,
        "get_working_set",
        AsyncMock(
            return_value=WorkingSet(
                resources=[
                    WorkingResource(
                        resource_type="artifact",
                        role="final_artifact",
                        reference="internal://room/audio.mp3",
                        label="audio.mp3",
                        producer_work_id=work_id,
                        metadata={"delivered": True, "source": "console://audio.mp3",
                                  "delivery_destination": "room"},
                    ),
                    WorkingResource(
                        resource_type="delivery_receipt",
                        role="delivery_receipt:audio.mp3",
                        reference="messenger_room_send_file:room:audio.mp3",
                        producer_work_id=uuid4() if evidence == "other_work" else work_id,
                        metadata={"tool": tool_name,
                                  "destination": "other-room" if evidence == "other_room" else "room",
                                  "filename": "console://other.mp3" if evidence == "other_file" else "console://audio.mp3",
                                  "uri": "internal://other/audio.mp3" if evidence == "other_destination" else "internal://room/audio.mp3"},
                    ),
                ]
            )
        ),
    )

    recovered = await executor_service.recover_after_verified_delivery(
        type("Work", (), {"work_id": work_id})(),
        result,
        failure_kind="empty_model_output",
    )

    assert recovered is expected
    assert result.success is expected
    if not expected:
        assert result.result == "UnexpectedModelBehavior: Exceeded maximum output retries (2)"
        assert "recovered_after_verified_delivery" not in result.metadata
        assert result.messages[-1].success is False
        return
    assert result.result == "Delivered artifact verified: audio.mp3."
    assert result.metadata["recovered_after_verified_delivery"] is True
    assert [message.tool_name for message in result.messages] == [
        "messenger_room_send_file"
    ]


@pytest.mark.asyncio
async def test_empty_output_without_delivery_receipt_stays_failed(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work_id = uuid4()
    result = ExecutionResult(
        prompt="Send it.",
        result="empty",
        success=False,
        messages=[
            AIMessage(
                type="tool",
                tool_name="messenger_room_send_file",
                content="File sent.",
            )
        ],
    )
    monkeypatch.setattr(
        executor_service.work_port,
        "get_working_set",
        AsyncMock(
            return_value=WorkingSet(
                resources=[
                    WorkingResource(
                        resource_type="artifact",
                        role="final_artifact",
                        reference="internal://room/audio.mp3",
                        producer_work_id=work_id,
                        metadata={"delivered": True},
                    )
                ]
            )
        ),
    )

    recovered = await executor_service.recover_after_verified_delivery(
        type("Work", (), {"work_id": work_id})(),
        result,
        failure_kind="empty_model_output",
    )

    assert recovered is False
    assert result.success is False


@pytest.mark.asyncio
async def test_final_cost_uses_attempt_base_cost(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(executor_service.work_port, "suspend_on_pending_input", AsyncMock(return_value=False))
    work = Work(
        id=uuid4(),
        label="Cost",
        status=WorkStatus.EXEC,
        ai=True,
        cost=2.75,
    )
    result = ExecutionResult(
        prompt="p",
        result="failure",
        success=False,
        cost=1.25,
        usage=AgentUsage(input_tokens=123, requests=2, token_quality="exact"),
        metadata={"runtime_run_id": "run-existing", "runtime_status": "failed"},
    )

    monkeypatch.setattr(
        executor_service.work_port,
        "save",
        AsyncMock(return_value=work),
    )
    from app.agent import planner_service
    from app.work import collab

    monkeypatch.setattr(collab, "suspend_on_pending_children", AsyncMock(return_value=False))
    monkeypatch.setattr(collab, "resolve_from_peer_work", AsyncMock())
    monkeypatch.setattr(collab, "maybe_fan_in", AsyncMock())
    monkeypatch.setattr(planner_service, "resume_parent", AsyncMock())

    await executor_service._update_work_after_execution(  # pyright: ignore[reportPrivateUsage]
        work,
        result,
        base_cost=2.75,
    )

    assert work.cost == pytest.approx(4.0)
    assert work.status == WorkStatus.ERROR
    stored = work.get_execution_result()
    assert stored is not None
    assert stored.metadata["runtime_run_id"] == "run-existing"
    assert stored.usage.input_tokens == 123
    assert stored.usage.requests == 2


@pytest.mark.asyncio
@pytest.mark.parametrize("milestone_state,required,wait,observation", [
    ("done", True, None, ""), ("blocked", True, None, "Missing target authorization"),
    ("blocked", True, None, ""), ("pending", True, None, ""),
    ("blocked", False, None, ""), ("skipped", False, None, ""),
    ("blocked", True, "input", ""), ("blocked", True, "children", ""),
    ("blocked", True, "authorization", ""),
])
async def test_final_outcome_preserves_declared_work_blockers(monkeypatch, milestone_state, required, wait, observation):
    """Expose unmet required work separately from execution failures and waits."""
    from app.agent import WorkPlan, planner_service
    from app.work import collab
    from app.work.schemas import Work as WorkSchema

    work = Work(id=uuid4(), label="Synthetic archive maintenance", status=WorkStatus.EXEC, cost=0.0,
                ai=True, effort="standard", auto_approve=False, objective_media_type="text/html")
    milestone = {
        "key": "archives", "label": "Update selected archives", "acceptance": "Changes saved",
        "state": milestone_state, "observation": observation,
    }
    if not required:
        milestone["required"] = False
    # Required cases deliberately use the legacy payload without the new field.
    plan = WorkPlan.model_validate({"milestones": [
        {"key": "answer", "label": "Prepare the reply", "acceptance": "Sources checked",
         "state": "done", "observation": "The answer is retained in the final result"},
        milestone,
    ], "next_action": "Request authorization" if milestone_state == "blocked" else "Check remaining work"})

    async def refresh_progress(_work):
        # Native tools save progress in another transaction during execution.
        work.data = {"work_plan": plan.model_dump(mode="json")}
        return wait == "input"

    monkeypatch.setattr(executor_service.work_port, "suspend_on_pending_input", refresh_progress)
    monkeypatch.setattr(executor_service.work_port, "save", AsyncMock(return_value=work))
    monkeypatch.setattr(collab, "suspend_on_pending_children", AsyncMock(return_value=wait == "children"))
    monkeypatch.setattr(collab, "resolve_from_peer_work", AsyncMock())
    monkeypatch.setattr(collab, "maybe_fan_in", AsyncMock())
    monkeypatch.setattr(planner_service, "resume_parent", AsyncMock())
    result = ExecutionResult(prompt="Update archives", result="Partial work retained",
        success=wait != "authorization", cost=0.25,
        messages=[AIMessage(type="tool", tool_name="file_edit", success=False,
            content="Optional note rejected before effect: exact target requires authorization")],
        **({"schema_version": "galaris.execution-result/v2", "disposition": "waiting_for_authorization",
            "authorization_requests": [uuid4()]} if wait == "authorization" else {}))

    await executor_service._update_work_after_execution(work, result, base_cost=0.5)

    stored = work.get_execution_result()
    assert stored is not None
    assert stored.result == "Partial work retained"
    assert work.cost == pytest.approx(0.75)
    if wait:
        assert work.status not in {WorkStatus.ERROR, WorkStatus.SUCCESS}
        assert stored.failure is None
        assert "blocked_milestones" not in stored.metadata
    elif milestone_state == "blocked" and required:
        assert work.status == WorkStatus.SUCCESS
        assert stored.success is True
        assert stored.failure is None
        assert stored.metadata["blocked_milestones"] == ["archives"]
        assert WorkSchema.model_validate(work).model_dump(mode="json")["outcome"] == "BLOCKED"
        assert work.data and (observation or milestone["label"]) in work.data["objective_blocker"]
    else:
        assert work.status == WorkStatus.SUCCESS
        assert stored.success is True
        assert stored.failure is None
        assert "blocked_milestones" not in stored.metadata


@pytest.mark.asyncio
async def test_failed_stream_waits_for_children_instead_of_ending_parent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(executor_service.work_port, "suspend_on_pending_input", AsyncMock(return_value=False))
    work = Work(
        id=uuid4(),
        label="Coordination interrompue",
        status=WorkStatus.EXEC,
        ai=True,
        cost=0.0,
    )
    result = ExecutionResult(
        prompt="Ask colleagues, then summarize.",
        result="Client disconnected during streaming",
        success=False,
        tools_used=["work_run"],
    )

    from app.work import collab

    async def suspend_parent(failed_work: Work) -> bool:
        from app.work import work_service
        from app.work.workflow import WorkEvent, transition

        transition(failed_work, WorkEvent.INTERRUPT_EXECUTION)
        work_service.suspend(failed_work, work_service.PAUSE_CHILD)
        return True

    monkeypatch.setattr(collab, "suspend_on_pending_children", suspend_parent)
    monkeypatch.setattr(
        executor_service.work_port,
        "save",
        AsyncMock(return_value=work),
    )
    fan_in = AsyncMock()
    monkeypatch.setattr(collab, "maybe_fan_in", fan_in)

    updated = await executor_service._update_work_after_execution(  # pyright: ignore[reportPrivateUsage]
        work,
        result,
        base_cost=0.0,
    )

    assert updated.status == WorkStatus.DISPATCH
    assert updated.paused is True
    saved_result = updated.get_execution_result()
    assert saved_result is not None
    assert saved_result.success is False
    fan_in.assert_awaited_once_with(work.id)
