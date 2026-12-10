from datetime import datetime, timezone
from inspect import signature
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest

from app.work import mcp as work_mcp
from app.work.models import Work, WorkStatus
from app.services.mcp_loader import McpToolContext


async def _persist_inspected_work(db, work):
    from app.agent.models import Agent, Title

    title = Title(label="Mx", gender="M")
    db.add(title)
    await db.flush()
    db.add(Agent(id=work.agent_id, code=f"inspection-{uuid4()}", first_name="Agent", last_name="Inspection", title_id=title.id))
    await db.flush()
    db.add(work)
    await db.flush()


def test_work_get_requires_one_canonical_selector_and_is_replay_safe() -> None:
    from app.conversation.mcp import work_get

    parameters = signature(work_get).parameters
    assert list(parameters) == ["ctx", "work_id"]
    assert parameters["work_id"].default is parameters["work_id"].empty
    definition = work_get.__galaris_mcp_tool__
    assert definition.effect_policy == "read"
    assert definition.concurrency_policy == "safe"


def _work(**kw: Any) -> Work:
    defaults = dict(
        id=uuid4(),
        label="Work",
        objective="Objective",
        status=WorkStatus.EXEC,
        plan=None,
        data={"language": "en"},
        cost=0.0,
        parent_id=None,
        agent_id=7,
        feedback=None,
        execution_result=None,
    )
    defaults.update(kw)
    return Work(**defaults)


def test_work_outcome_distinguishes_a_skipped_plan_leaf_from_its_error_phase() -> None:
    skipped = _work(
        status=WorkStatus.ERROR,
        data={"plan_skipped": True},
    )
    failed = _work(status=WorkStatus.ERROR)

    assert work_mcp._work_outcome(skipped) == "SKIPPED"  # pyright: ignore[reportPrivateUsage]
    assert work_mcp._work_outcome(failed) == "ERROR"  # pyright: ignore[reportPrivateUsage]


@pytest.mark.asyncio
async def test_create_work_never_auto_approves(db) -> None:
    """An agent-created MCP work never carries auto_approve, preventing privilege escalation."""
    sender, recipient = await _delegating_agents(db)
    work_id = await work_mcp.create_work(
        requester_agent_id=sender.id,
        agent_id=recipient.id,
        label="Do something",
        objective="Delegated objective",
    )

    await db.flush()
    created = await db.get(Work, work_id)
    assert created.auto_approve is False


async def _delegating_agents(db):
    from sqlalchemy import select
    from app.agent.models import Agent, Title
    from app.agent.dialogue_service import set_agent_membership
    from app.connection.facade import get_or_create_connection
    from app.services import ServiceModel
    from core.team import TeamModel

    title_id = await db.scalar(select(Title.id).limit(1))
    agents = [Agent(code=f"delegate-{uuid4().hex[:12]}", first_name="Synthetic", last_name=name,
                    title_id=title_id) for name in ("Sender", "Recipient")]
    db.add_all(agents)
    await db.flush()
    team = TeamModel(name=f"Synthetic Work delegation {uuid4()}")
    db.add(team)
    await db.flush()
    for agent in agents:
        await set_agent_membership(team.id, agent.id, True)
    service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "work"))
    await get_or_create_connection(service_id, agents[0].id, commit=False)
    return agents


@pytest.mark.asyncio
async def test_create_work_nests_under_source(db) -> None:
    """A delegated work preserves its creator and causal Topic/contact scope in PostgreSQL."""
    from app.memory.models import MemoryItem
    from app.topic import Topic

    sender, recipient = await _delegating_agents(db)
    topic = Topic(title="Synthetic delegation topic")
    contact = MemoryItem(owner_agent_id=sender.id, memory_resource_id="synthetic-contact",
                         memory_content_hash="0" * 64)
    grandparent = _work(agent_id=sender.id)
    db.add_all([topic, contact, grandparent])
    await db.flush()
    source = _work(agent_id=sender.id, parent_id=grandparent.id,
                   topic_id=topic.id, contact_memory_item_id=contact.id)
    db.add(source)
    await db.flush()
    work_id = await work_mcp.create_work(
        requester_agent_id=sender.id,
        agent_id=recipient.id,
        label="Delegation",
        objective="Delegated objective",
        source_work_id=source.id,
    )

    await db.flush()
    child = await db.get(Work, work_id)
    assert child.source_work_id == source.id
    assert child.parent_id == source.id
    assert (child.data or {}).get("delegated") is True
    assert child.topic_id == topic.id
    assert child.contact_memory_item_id == contact.id


@pytest.mark.asyncio
async def test_delegation_blocked_when_creator_user_paused(monkeypatch: pytest.MonkeyPatch) -> None:
    """A work item paused by a human cannot create a child_work."""
    from app.work import work_service

    held = _work(paused=True, data={"pause_reasons": ["user"]})
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=held))
    msg = await work_mcp.delegation_blocked_message(held.id)
    assert msg is not None and "pause" in msg.lower()

    # Automatic child waiting is not a human pause, so delegation is allowed.
    waiting = _work(paused=True, data={"pause_reasons": ["child"]})
    monkeypatch.setattr(work_service, "get_by_id", AsyncMock(return_value=waiting))
    assert await work_mcp.delegation_blocked_message(waiting.id) is None


@pytest.mark.asyncio
async def test_work_run_raises_when_delegation_blocked(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class _Session:
        async def __aenter__(self):
            return self

        async def __aexit__(self, *args):
            return None

    monkeypatch.setattr(
        "core.database.database.get_db_session",
        lambda: _Session(),
    )
    monkeypatch.setattr(
        work_mcp,
        "delegation_blocked_message",
        AsyncMock(return_value="Delegation blocked."),
    )

    with pytest.raises(ValueError, match="Delegation blocked"):
        await work_mcp.mcp_run_work(
            McpToolContext(agent_id=7, runtime="hermes", work_id=uuid4()),
            agent_id=8,
            label="Subtask",
            objective="Execute",
        )


@pytest.mark.asyncio
async def test_work_run_returns_canonical_work_uri(
    monkeypatch: pytest.MonkeyPatch,
    db,
) -> None:
    from app.conversation.mcp import work_run
    from core.team import TeamModel
    from app.agent.models import Agent, Title
    from app.agent.dialogue_service import set_agent_membership
    from app.services.contracts import ToolExecutionContext, tool_execution

    team = TeamModel(name="Delegation team")
    title = Title(label="Mx", gender="M")
    db.add_all([team, title])
    await db.flush()
    db.add_all([Agent(id=aid, code=f"peer-{aid}", first_name="Peer", last_name=str(aid), title_id=title.id) for aid in (7, 8)])
    await db.flush()
    await set_agent_membership(team.id, 7, True)
    await set_agent_membership(team.id, 8, True)
    from sqlalchemy import select
    from app.connection.facade import get_or_create_connection, set_management_scope, set_work_delegation_scope
    from app.services import ServiceModel

    work_service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "work"))
    connection = await get_or_create_connection(work_service_id, 7, active=True)

    monkeypatch.setattr("app.work.runner.go_next", lambda *_args, **_kwargs: None)
    source = _work(agent_id=7)
    db.add(source)
    await db.flush()
    ctx = McpToolContext(agent_id=7, runtime="hermes", work_id=source.id)

    await set_management_scope(connection.id, "all", authorized=True)
    await set_work_delegation_scope(connection.id, "personal", authorized=True)
    with pytest.raises(PermissionError):
        await work_mcp.mcp_run_work(ctx, agent_id=8, label="Personal scope", objective="Execute")
    await set_management_scope(connection.id, None, authorized=True)
    await set_work_delegation_scope(connection.id, None, authorized=True)
    execution = ToolExecutionContext(uuid4(), "work_run")
    with tool_execution(execution):
        result = await work_run(ctx, agent_id=8, label="Subtask", objective="<p>Execute")

    from uuid import UUID
    assert isinstance(result, str) and result.startswith("galaris://work/")
    await db.flush()
    child = await db.get(Work, UUID(result.removeprefix("galaris://work/")))
    assert (child.parent_id, child.requester_agent_id, child.agent_id) == (source.id, 7, 8)
    assert child.objective == "<p>Execute</p>"
    assert execution.wait_for_children is False

    team.deleted_at = datetime.now(timezone.utc)
    await db.flush()
    with pytest.raises(PermissionError):
        await work_mcp.mcp_run_work(ctx, agent_id=8, label="Archived team", objective="Execute")
    team.deleted_at = None
    await db.flush()
    await set_agent_membership(team.id, 8, False)
    with pytest.raises(PermissionError):
        await work_mcp.mcp_run_work(ctx, agent_id=8, label="Denied", objective="Execute")

    await set_work_delegation_scope(connection.id, "all", authorized=True)
    cross_team = await work_mcp.mcp_run_work(ctx, agent_id=8, label="Cross-team delegation", objective="Execute")
    assert cross_team != result and cross_team.startswith("galaris://work/")


@pytest.mark.asyncio
async def test_work_run_rejects_a_missing_target_agent(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        work_mcp,
        "delegation_blocked_message",
        AsyncMock(return_value=None),
    )
    monkeypatch.setattr(
        work_mcp,
        "_delegation_target_exists",
        AsyncMock(return_value=False),
    )
    monkeypatch.setattr(work_mcp, "_context_language", AsyncMock(return_value="en"))
    monkeypatch.setattr("app.agent.require_peer_interaction", AsyncMock())
    run_work = AsyncMock()
    monkeypatch.setattr(work_mcp, "run_work", run_work)

    with pytest.raises(ValueError, match="Agent 17 does not exist"):
        await work_mcp.mcp_run_work(
            McpToolContext(agent_id=7, runtime="internal", work_id=uuid4()),
            agent_id=17,
            label="Missing peer",
            objective="Review the implementation.",
        )

    run_work.assert_not_awaited()


@pytest.mark.asyncio
async def test_work_run_rejects_self_delegation_before_creating_work(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    class _Session:
        async def __aenter__(self):
            return self

        async def __aexit__(self, *args):
            return None

    monkeypatch.setattr("core.database.database.get_db_session", lambda: _Session())
    run_work = AsyncMock()
    monkeypatch.setattr(work_mcp, "run_work", run_work)
    monkeypatch.setattr(work_mcp, "_context_language", AsyncMock(return_value="en"))

    with pytest.raises(ValueError, match="Self-delegation rejected"):
        await work_mcp.mcp_run_work(
            McpToolContext(agent_id=2, runtime="hermes", work_id=uuid4()),
            agent_id=2,
            label="Ask Vega",
            objective="Ask Vega to choose.",
        )

    run_work.assert_not_awaited()


@pytest.mark.asyncio
async def test_stop_work_refuses_current_root(monkeypatch: pytest.MonkeyPatch) -> None:
    target = _work()
    ctx = McpToolContext(agent_id=7, runtime="internal", work_id=target.id)
    monkeypatch.setattr(work_mcp, "_resolve_work", AsyncMock(return_value=target))
    monkeypatch.setattr(work_mcp, "_context_language", AsyncMock(return_value="en"))

    with pytest.raises(ValueError, match="Self-stop"):
        await work_mcp.stop_work(ctx, work_id=str(target.id))


@pytest.mark.asyncio
async def test_stop_work_marks_root_and_children_error(
    monkeypatch: pytest.MonkeyPatch, db,
) -> None:
    sender, _ = await _delegating_agents(db)
    root = _work(status=WorkStatus.DISPATCH, paused=True, agent_id=sender.id)
    source = _work(agent_id=sender.id)
    db.add_all([root, source])
    await db.flush()
    child = _work(parent_id=root.id, status=WorkStatus.DISPATCH, agent_id=sender.id)
    done = _work(parent_id=root.id, status=WorkStatus.SUCCESS, agent_id=sender.id)
    db.add_all([child, done])
    await db.flush()
    monkeypatch.setattr("app.work.scheduler.cancel", lambda _work_id: False)
    monkeypatch.setattr("app.work.scheduler.wake", lambda *args, **kwargs: None)

    result = await work_mcp.stop_work(
        McpToolContext(agent_id=sender.id, runtime="internal", work_id=source.id),
        work_id=f"galaris://work/{root.id}",
        reason="planning is too expensive",
    )

    assert result["stopped"] is True
    assert result["resource_uri"] == f"galaris://work/{root.id}"
    assert result["stopped_work_uris"] == [
        f"galaris://work/{root.id}",
        f"galaris://work/{child.id}",
    ]
    assert root.status == WorkStatus.ERROR
    assert child.status == WorkStatus.ERROR
    assert done.status == WorkStatus.SUCCESS
    assert "planning is too expensive" in (root.feedback or "")


@pytest.mark.asyncio
async def test_get_work_exposes_manual_pause(monkeypatch: pytest.MonkeyPatch, db) -> None:
    work_id = uuid4()
    work = _work(
        id=work_id,
        status=WorkStatus.PLAN,
        paused=True,
        data={"pause_reasons": ["user"]},
    )
    monkeypatch.setattr(
        work_mcp,
        "_get_work_light",
        AsyncMock(return_value={
            "id": work_id,
            "label": "Report",
            "agent_id": 7,
            "requester_agent_id": None,
            "ai": True,
            "status": WorkStatus.PLAN,
            "paused": True,
            "objectives": "Write a report",
            "objectives_chars": 18,
            "feedback": None,
            "feedback_chars": 0,
        }),
    )
    monkeypatch.setattr(work_mcp, "_get_agents_light", AsyncMock(return_value={}))
    monkeypatch.setattr(work_mcp, "_resolve_work", AsyncMock(return_value=work))
    from app.work import work_service

    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(
        "app.agent.planner_service.get_progress",
        AsyncMock(return_value={"current": "Research", "percent": 40}),
    )

    await _persist_inspected_work(db, work)
    result = await work_mcp.get_work(work_id)

    assert result["paused"] is True
    assert result["resource_uri"] == f"galaris://work/{work_id}"
    assert result["status"] == "PLAN"
    assert result["operational_state"] == "PAUSED"
    assert result["progress"]["current"] == "Research"
    assert result["latest_attempt"] is None
    assert result["latest_llm_call"] is None
    assert result["execution_context"] == {"effort": "standard"}


@pytest.mark.asyncio
async def test_get_work_exposes_structured_terminal_failure(
    monkeypatch: pytest.MonkeyPatch,
    db,
) -> None:
    work_id = uuid4()
    work = _work(
        id=work_id,
        status=WorkStatus.ERROR,
        execution_result={
            "prompt": "Create and deliver a file",
            "result": "A long aggregate whose tail is not part of compact feedback",
            "success": False,
            "metadata": {
                "failure_code": "UNMET_DELIVERY_CONTRACT",
                "failure_reason": "No durable delivery receipt was recorded.",
            },
        },
    )
    monkeypatch.setattr(
        work_mcp,
        "_get_work_light",
        AsyncMock(return_value={
            "id": work_id,
            "label": "Report",
            "agent_id": 7,
            "requester_agent_id": None,
            "ai": True,
            "status": WorkStatus.ERROR,
            "paused": False,
            "objectives": "Create and deliver a file",
            "objectives_chars": 25,
            "feedback": "Aggregate",
            "feedback_chars": 9,
        }),
    )
    monkeypatch.setattr(work_mcp, "_get_agents_light", AsyncMock(return_value={}))
    monkeypatch.setattr(work_mcp, "_resolve_work", AsyncMock(return_value=work))
    diagnostics_db = SimpleNamespace(scalar=AsyncMock(side_effect=[None, None]))
    monkeypatch.setattr(work_mcp, "get_db", lambda: diagnostics_db)
    from app.work import work_service

    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(
        "app.agent.planner_service.get_progress",
        AsyncMock(return_value=None),
    )

    await _persist_inspected_work(db, work)
    result = await work_mcp.get_work(work_id)

    assert result["failure_code"] == "UNMET_DELIVERY_CONTRACT"
    assert result["failure_reason"] == "No durable delivery receipt was recorded."
    assert result["failure_source"] == "execution_metadata"
    assert result["execution_context"]["success"] is False


@pytest.mark.asyncio
async def test_get_work_exposes_actionable_unstructured_terminal_failure(
    monkeypatch: pytest.MonkeyPatch,
    db,
) -> None:
    work_id = uuid4()
    attempt_id = uuid4()
    llm_call_id = uuid4()
    run_id = uuid4()
    started_at = datetime(2026, 8, 17, 9, 0, tzinfo=timezone.utc)
    finished_at = datetime(2026, 8, 17, 9, 2, tzinfo=timezone.utc)
    work = _work(
        id=work_id,
        status=WorkStatus.ERROR,
        effort="high",
        attempt_count=3,
        last_error="The scheduler stored the aggregate result as its last error.",
        execution_result={
            "prompt": "Prepare editorial proposals",
            "result": "A useful partial proposal.",
            "success": False,
            "tools_used": ["file_read", "file_read"],
            "messages": [
                {
                    "type": "text",
                    "content": "Provider stream closed before the terminal event.",
                    "success": False,
                }
            ],
            "metadata": {
                "run_id": str(run_id),
                "runtime_status": "failed",
                "driver_code": "internal",
                "model_code": "editorial-model",
                "private_debug_payload": "must not be exposed",
            },
        },
    )
    latest_attempt = SimpleNamespace(
        id=attempt_id,
        attempt_number=3,
        phase="DISPATCH",
        status="ERROR",
        retryable=False,
        error="Attempt ended with an unsuccessful execution result.",
        started_at=started_at,
        finished_at=finished_at,
    )
    latest_llm_call = SimpleNamespace(
        id=llm_call_id,
        status="failed",
        provider_name="openai",
        effective_model="gpt-test",
        requested_model="gpt-fallback",
        finish_reason="length",
        error="Provider response was incomplete.",
        started_at=started_at,
        completed_at=finished_at,
        duration=120.0,
    )
    diagnostics_db = SimpleNamespace(
        scalar=AsyncMock(side_effect=[latest_attempt, latest_llm_call])
    )
    monkeypatch.setattr(work_mcp, "get_db", lambda: diagnostics_db)
    monkeypatch.setattr(
        work_mcp,
        "_get_work_light",
        AsyncMock(return_value={
            "id": work_id,
            "label": "Editorial proposal",
            "agent_id": 7,
            "requester_agent_id": None,
            "ai": False,
            "status": WorkStatus.ERROR,
            "paused": False,
            "objectives": "Prepare editorial proposals",
            "objectives_chars": 27,
            "feedback": "A useful partial proposal.",
            "feedback_chars": 26,
        }),
    )
    monkeypatch.setattr(work_mcp, "_get_agents_light", AsyncMock(return_value={}))
    monkeypatch.setattr(work_mcp, "_resolve_work", AsyncMock(return_value=work))
    from app.work import work_service

    monkeypatch.setattr(work_service, "get_children", AsyncMock(return_value=[]))
    monkeypatch.setattr(
        "app.agent.planner_service.get_progress",
        AsyncMock(return_value=None),
    )

    await _persist_inspected_work(db, work)
    result = await work_mcp.get_work(work_id)

    assert result["failure_code"] is None
    assert result["failure_reason"] == "Provider stream closed before the terminal event."
    assert result["failure_source"] == "execution_message"
    assert result["last_error"] == (
        "The scheduler stored the aggregate result as its last error."
    )
    assert result["attempt_count"] == 3
    assert result["latest_attempt"] == {
        "id": str(attempt_id),
        "attempt_number": 3,
        "phase": "DISPATCH",
        "status": "ERROR",
        "retryable": False,
        "error": "Attempt ended with an unsuccessful execution result.",
        "started_at": started_at.isoformat(),
        "finished_at": finished_at.isoformat(),
    }
    assert result["latest_llm_call"]["id"] == str(llm_call_id)
    assert result["latest_llm_call"]["status"] == "failed"
    assert result["latest_llm_call"]["finish_reason"] == "length"
    assert result["latest_llm_call"]["error"] == "Provider response was incomplete."
    assert result["execution_context"] == {
        "run_id": str(run_id),
        "runtime_status": "failed",
        "driver_code": "internal",
        "model_code": "editorial-model",
        "effort": "high",
        "success": False,
        "tools_used": ["file_read"],
    }


def test_terminal_diagnostics_distinguish_deadline_from_earlier_tool_failure() -> None:
    assert work_mcp._actionable_attempt_failure(  # pyright: ignore[reportPrivateUsage]
        "TimeoutError: Work action exceeded its configured deadline of 1800 seconds."
    ) == "TimeoutError: Work action exceeded its configured deadline of 1800 seconds."
    assert work_mcp._actionable_attempt_failure(  # pyright: ignore[reportPrivateUsage]
        "The action returned a failed result."
    ) is None


@pytest.mark.asyncio
@pytest.mark.parametrize("legacy_metadata", [False, True])
async def test_terminal_diagnostics_prefer_structured_failure_to_partial_feedback(
    monkeypatch: pytest.MonkeyPatch,
    legacy_metadata: bool,
) -> None:
    reason = "Work remains blocked: selected_titles"
    partial_feedback = "Four updates succeeded; one target remains blocked."
    work = _work(
        status=WorkStatus.ERROR,
        execution_result={
            "prompt": "Update selected titles",
            "result": partial_feedback,
            "success": False,
            "failure": {"code": "runtime", "message": reason, "retry": "never"},
            "metadata": {"failure_code": "WORK_BLOCKED", "failure_reason": reason}
            if legacy_metadata else {},
            "messages": [{"type": "tool", "tool_name": "file_rename",
                "content": "An earlier rename was rejected", "success": False}],
        },
    )
    attempt = SimpleNamespace(id=uuid4(), attempt_number=1, phase="DISPATCH",
        status="ERROR", retryable=False, error=partial_feedback,
        started_at=None, finished_at=None)
    monkeypatch.setattr(work_mcp, "get_db", lambda: SimpleNamespace(
        scalar=AsyncMock(side_effect=[attempt, None])))

    diagnostics = await work_mcp._terminal_error_diagnostics(
        work, work.get_execution_result(),
    )

    assert diagnostics["failure_reason"] == reason
    assert diagnostics["failure_code"] == ("WORK_BLOCKED" if legacy_metadata else "runtime")
    assert diagnostics["failure_source"] == (
        "execution_metadata" if legacy_metadata else "execution_failure"
    )


@pytest.mark.asyncio
async def test_terminal_diagnostics_never_hide_the_only_recorded_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    work = _work(
        status=WorkStatus.ERROR,
        last_error=None,
        attempt_count=1,
        execution_result={
            "prompt": "Do the work",
            "result": "The runtime returned only this terminal failure.",
            "success": False,
        },
    )
    diagnostics_db = SimpleNamespace(scalar=AsyncMock(side_effect=[None, None]))
    monkeypatch.setattr(work_mcp, "get_db", lambda: diagnostics_db)

    diagnostics = await work_mcp._terminal_error_diagnostics(  # pyright: ignore[reportPrivateUsage]
        work,
        work.get_execution_result(),
    )

    assert diagnostics["failure_reason"] == (
        "The runtime returned only this terminal failure."
    )
    assert diagnostics["failure_source"] == "execution_result"
