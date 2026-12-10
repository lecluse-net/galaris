"""Integration tests for work and LLM-call inspection MCP tools."""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone
from uuid import uuid4

import pytest
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent.models import Agent, Title
from app.llm import llm_call_service
from app.llm.mcp import inspect_llm_calls, mcp_llm_call, mcp_llm_calls
from app.llm.models import LLMCall
from app.work.mcp import inspect_work_items, mcp_work, mcp_work_items
from app.conversation.mcp import work_cancel, work_get, work_pause, work_resume, work_run
from app.work.models import Work, WorkAmendment, WorkAttempt, WorkStatus
from app.services.mcp_loader import McpToolContext

_CTX = McpToolContext(agent_id=1, runtime="internal")


@pytest.mark.asyncio
async def test_work_get_exposes_latest_attempt_while_work_is_running(db):

    agent = await _agent(db)
    lease = uuid4()
    work = Work(agent_id=agent.id, label="Running", objective="Work", status=WorkStatus.EXEC,
                lease_token=lease, attempt_count=2)
    db.add(work)
    await db.flush()
    attempt = WorkAttempt(work_id=work.id, attempt_number=2, phase="EXEC", status="CLAIMED",
                          worker_id="worker", lease_token=lease)
    db.add(attempt)
    await db.flush()
    response = await work_get(McpToolContext(agent_id=agent.id, runtime="internal"), str(work.id))
    assert response["latest_attempt"]["id"] == str(attempt.id)
    assert response["latest_attempt"]["attempt_number"] == response["attempt_count"] == 2
    assert response["activity"]["operational"]["operational_state"] == "RUNNING"
    assert response["activity"]["last_activity_at"] is not None


@pytest.mark.asyncio
async def test_work_access_separates_other_agents_work_from_live_admin(db):
    from sqlalchemy import select
    from app.connection import Connection
    from app.services import ServiceModel
    from app.work.resource_facade import list_work_resources, read_work_resource
    from core.team import TeamModel
    from app.agent.dialogue_service import set_agent_membership

    owner = await _agent(db)
    peer = await _agent(db)
    team = TeamModel(name="Same team does not grant work management")
    db.add(team)
    await db.flush()
    for agent in (owner, peer):
        await set_agent_membership(team.id, agent.id, True)
    target = Work(agent_id=owner.id, label="Private work", objective="Private objective")
    db.add(target)
    await db.flush()
    ctx = McpToolContext(agent_id=peer.id, runtime="internal")
    uri = f"galaris://work/{target.id}"
    for selector in (uri, str(target.id)[:8]):
        with pytest.raises(PermissionError):
            await work_get(ctx, selector)
        with pytest.raises(PermissionError):
            await work_cancel(ctx, selector)
    assert await read_work_resource(target.id, actor_agent_id=peer.id) is None
    assert await list_work_resources(actor_agent_id=peer.id) == []

    tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == "work"))
    connection = Connection(agent_id=peer.id, service_id=tool.id, active=False)
    db.add(connection)
    await db.flush()
    with pytest.raises(PermissionError):
        await work_cancel(ctx, uri)
    connection.active = True
    await db.flush()
    from app.connection.facade import set_management_scope
    await set_management_scope(connection.id, "team", authorized=True)
    assert (await work_get(ctx, uri))["id"] == str(target.id)
    assert await read_work_resource(target.id, actor_agent_id=peer.id) is not None
    assert await read_work_resource(target.id, actor_agent_id=peer.id, allow_delegation=False) is None
    assert [row["id"] for row in await list_work_resources(actor_agent_id=peer.id)] == [str(target.id)]
    from app.conversation import ConversationTurn

    turn = ConversationTurn(room_id=uuid4(), round_id=uuid4(), agent_id=peer.id, language="en",
        origin="text", objective="Inspect the Work", messages=())
    chat = McpToolContext(agent_id=peer.id, runtime="internal", conversation_only=True,
                          resources={"conversation_turn": turn})
    assert (await work_get(chat, work_id=uri))["id"] == str(target.id)
    connection.active = False
    await db.flush()
    with pytest.raises(PermissionError):
        await work_get(ctx, uri)
    with pytest.raises(PermissionError):
        await work_cancel(ctx, uri)
    with pytest.raises(ValueError, match="not found"):
        await work_get(chat, work_id=uri)
    assert target.status == WorkStatus.CREATE
    connection.active = True
    await db.flush()
    assert (await work_cancel(ctx, uri))["stopped"] is True
    assert target.status == WorkStatus.ERROR

    own_work = Work(agent_id=peer.id, label="Own work", objective="Own objective")
    db.add(own_work)
    connection.active = False
    await db.flush()
    assert (await work_cancel(ctx, str(own_work.id)))["stopped"] is True


@pytest.mark.asyncio
async def test_requester_manages_only_its_delegated_subtree_and_respects_holds(db, monkeypatch):
    from app.work import work_service
    from app.work.resource_facade import list_work_resources
    from app.services.contracts import ToolPermissionRejectedError

    owner = await _agent(db)
    requester = await _agent(db)
    outsider = await _agent(db)
    source = Work(agent_id=requester.id, label="Delegation source", status=WorkStatus.EXEC)
    db.add(source)
    await db.flush()
    requested = Work(agent_id=owner.id, requester_agent_id=requester.id, parent_id=source.id,
        source_work_id=source.id, data={"delegated": True}, label="Requested Work", objective="Review notes.")
    private = Work(agent_id=owner.id, label="Unrelated Work")
    db.add_all([requested, private])
    await db.flush()
    leaf = Work(agent_id=owner.id, parent_id=requested.id, label="Delegated Work leaf")
    db.add(leaf)
    await db.flush()
    monkeypatch.setattr("app.work.runner.go_next", lambda *_args, **_kwargs: None)

    ctx = McpToolContext(agent_id=requester.id, runtime="internal", work_id=source.id)
    foreign_ctx = McpToolContext(agent_id=outsider.id, runtime="internal")
    uri = f"galaris://work/{requested.id}"
    private_uri = f"galaris://work/{private.id}"
    assert {item["id"] for item in await list_work_resources(actor_agent_id=requester.id)} == {
        str(source.id), str(requested.id),
    }
    for action in (work_get, work_cancel, work_pause, work_resume):
        with pytest.raises(PermissionError):
            await action(ctx, work_id=private_uri)
        with pytest.raises(PermissionError):
            await action(foreign_ctx, work_id=uri)
    with pytest.raises(ToolPermissionRejectedError):
        await work_run(foreign_ctx, disposition="AMEND_QUEUED", target_work_id=uri,
                       expected_revision=requested.revision, objective="An unauthorized change.")

    await work_service.pause_tree(requested.id)
    paused = await work_pause(ctx, work_id=uri)
    inherited_hold = f"agent:{requester.id}:{requested.id}"
    assert set(paused["pause_reasons"]) == {"user", inherited_hold}
    await work_service.pause_tree(leaf.id, actor_agent_id=requester.id)
    assert set(work_service.pause_reasons(leaf)) == {"user", inherited_hold, f"agent:{requester.id}:{leaf.id}"}
    await work_service.resume_tree(leaf.id, actor_agent_id=requester.id)
    assert set(work_service.pause_reasons(leaf)) == {"user", inherited_hold}
    owner_ctx = McpToolContext(agent_id=owner.id, runtime="internal")
    assert (await work_resume(owner_ctx, work_id=uri))["action"] == "unchanged"
    assert (await work_resume(ctx, work_id=uri))["pause_reasons"] == ["user"]
    assert work_service.pause_reasons(leaf) == ["user"]
    await work_service.resume_tree(requested.id)
    assert (await work_pause(ctx, work_id=uri))["operational_state"] == "PAUSED"
    assert (await work_resume(ctx, work_id=uri))["operational_state"] == "QUEUED"

    visible = await work_get(ctx, uri)
    assert visible["amendable"]
    assert (await work_run(ctx, disposition="AMEND_QUEUED", target_work_id=uri,
        expected_revision=visible["revision"] - 1, objective="Stale instruction."))["action"] == "CONFLICT"
    arguments = dict(disposition="AMEND_QUEUED", target_work_id=uri,
                     expected_revision=visible["revision"], objective="<p>Also check the citations.")
    amended = await work_run(ctx, **arguments)
    repeated = await work_run(ctx, **arguments)
    assert amended["amended"] and amended["id"] == str(requested.id)
    assert not repeated["amended"] and repeated["amendment_id"] == amended["amendment_id"]
    assert repeated["objectives"].count("<p>Also check the citations.</p>") == 1
    assert (await work_cancel(ctx, work_id=uri))["stopped"] is True
    assert requested.status == leaf.status == WorkStatus.ERROR
    assert source.status == WorkStatus.EXEC and private.status == WorkStatus.CREATE
    assert (await work_cancel(ctx, work_id=uri))["stopped"] is False
    after_stop = await work_resume(ctx, work_id=uri)
    assert after_stop["action"] == "unchanged" and after_stop["status"] == "ERROR"

    human_cancelled = Work(agent_id=owner.id, requester_agent_id=requester.id, label="Human-cancelled Work")
    db.add(human_cancelled)
    await db.flush()
    await work_service.cancel(human_cancelled.id, human_cancelled.revision)
    after_human_cancel = await work_resume(ctx, work_id=f"galaris://work/{human_cancelled.id}")
    assert after_human_cancel["action"] == "unchanged" and after_human_cancel["status"] == "ERROR"


async def _agent(db: AsyncSession) -> Agent:
    title = Title(label="Mx", gender="N")
    db.add(title)
    await db.flush()
    agent = Agent(
        title_id=title.id,
        first_name="Ada",
        last_name="Lovelace",
        job_title="Analyst",
        code=f"ada-{uuid4().hex[:8]}",
    )
    db.add(agent)
    await db.flush()
    return agent


@pytest.mark.asyncio
async def test_work_returns_complete_json_with_relations(db: AsyncSession) -> None:
    agent = await _agent(db)
    created_at = datetime(2026, 7, 15, 8, 30, tzinfo=timezone.utc)
    work = Work(
        label="Inspect me",
        objective="Complete objective",
        status=WorkStatus.DISPATCH,
        paused=True,
        agent_id=agent.id,
        data={"language": "en", "key": "value", "pause_reasons": ["await"]},
        created_at=created_at,
    )
    db.add(work)
    await db.flush()
    child = Work(
        label="Child",
        objective="Child objective",
        parent_id=work.id,
        agent_id=agent.id,
        paused=True,
        data={
            "pause_reasons": ["await"],
            "awaiting_reply": {
                "peer_user_id": "sophie",
                "peer_display": "Sophie",
                "deadline": "2026-07-15T09:30:00+00:00",
            },
        },
        created_at=created_at + timedelta(minutes=1),
    )
    call = LLMCall(
        work_id=work.id,
        agent_id=agent.id,
        provider_name="test-provider",
        requested_model="test-model",
        effective_model="test-model",
        request_messages=[{"role": "user", "content": "hello"}],
        prompt="hello",
        response_text="world",
        started_at=created_at + timedelta(minutes=2),
        created_at=created_at + timedelta(minutes=2),
        updated_at=created_at + timedelta(minutes=2),
    )
    dream_call = LLMCall(
        work_id=work.id,
        agent_id=agent.id,
        correlation_ref=f"dream-receipt:{uuid4()}",
        provider_name="dream-provider",
        requested_model="dream-model",
        effective_model="dream-model",
        request_messages=[{"role": "user", "content": "extract memory"}],
        prompt="extract memory",
        response_text='{"operations":[]}',
        started_at=created_at + timedelta(minutes=3),
        created_at=created_at + timedelta(minutes=3),
        updated_at=created_at + timedelta(minutes=3),
    )
    attempt = WorkAttempt(
        work_id=work.id,
        attempt_number=1,
        phase="EXEC",
        status="SUCCESS",
        worker_id="worker-1",
        lease_token=uuid4(),
        data={"checkpoint": "done"},
    )
    amendment = WorkAmendment(
        work_id=work.id,
        source_kind="conversation_round",
        source_id="text:round-1",
        idempotency_key="inspection-amendment-key",
        disposition="AMEND_QUEUED",
        instruction="Also produce a PDF.",
        reason="Same deliverable.",
    )
    db.add_all([child, call, dream_call, attempt, amendment])
    await db.commit()

    work_calls = await llm_call_service.list_calls(work_id=work.id)
    assert [item.id for item in work_calls] == [call.id]

    raw = await mcp_work(McpToolContext(agent_id=agent.id, runtime="internal"), str(work.id))
    payload = json.loads(raw)

    assert payload["id"] == str(work.id)
    assert payload["resource_uri"] == f"galaris://work/{work.id}"
    assert payload["objective"] == "<p>Complete objective</p>"
    assert payload["data"]["key"] == "value"
    assert payload["owner"] == {
        "id": agent.id,
        "first_name": "Ada",
        "last_name": "Lovelace",
        "code": agent.code,
        "job_title": "Analyst",
    }
    assert payload["child_work_items"][0]["id"] == str(child.id)
    assert payload["child_work_items"][0]["resource_uri"] == f"galaris://work/{child.id}"
    assert payload["child_work_items"][0]["objective"] == "<p>Child objective</p>"
    assert payload["llm_calls"] == [str(call.id)]
    assert payload["attempts"][0]["attempt_number"] == 1
    assert payload["amendments"][0]["id"] == str(amendment.id)
    assert payload["amendments"][0]["instruction"] == "Also produce a PDF."
    assert payload["operational_state"] == "WAITING"
    assert payload["waits"][0]["peer_display"] == "Sophie"
    assert payload["waits"][0]["question"] == "Child objective"


@pytest.mark.asyncio
async def test_work_items_filters_inclusive_range_and_owner(db: AsyncSession) -> None:
    agent = await _agent(db)
    start = datetime(2026, 7, 15, 8, 0, tzinfo=timezone.utc)
    end = datetime(2026, 7, 15, 9, 0, tzinfo=timezone.utc)
    first = Work(
        label="First",
        objective="At the beginning",
        agent_id=agent.id,
        created_at=start,
    )
    last = Work(
        label="Last",
        objective="At the end",
        agent_id=agent.id,
        created_at=end,
    )
    outside = Work(
        label="Outside",
        objective="Too late",
        agent_id=agent.id,
        created_at=end + timedelta(microseconds=1),
    )
    db.add_all([first, last, outside])
    await db.commit()

    raw = await mcp_work_items(McpToolContext(agent_id=agent.id, runtime="internal"), start, end, limit=1)
    payload = json.loads(raw)

    assert payload == [{
        "id": str(last.id),
        "resource_uri": f"galaris://work/{last.id}",
        "label": "Last",
        "objective": "At the end",
        "owner": {
            "id": agent.id,
            "first_name": "Ada",
            "last_name": "Lovelace",
            "code": agent.code,
            "job_title": "Analyst",
        },
        "created_at": end.isoformat(),
    }]


@pytest.mark.asyncio
async def test_llm_call_and_llm_calls_return_complete_json_and_ids(db: AsyncSession) -> None:
    agent = await _agent(db)
    start = datetime(2026, 7, 15, 8, 0, tzinfo=timezone.utc)
    end = datetime(2026, 7, 15, 9, 0, tzinfo=timezone.utc)
    work = Work(
        label="Owner work",
        objective="Work objective",
        agent_id=agent.id,
        created_at=start,
    )
    db.add(work)
    await db.flush()
    first = LLMCall(
        work_id=work.id,
        agent_id=agent.id,
        provider_name="provider",
        requested_model="requested",
        effective_model="effective",
        request_messages=[{"role": "user", "content": "question"}],
        prompt="question",
        system_prompt="system",
        response_text="answer",
        reasoning="reasoning",
        tool_calls=[{"id": "tool-1", "name": "demo", "arguments": {}}],
        usage={"prompt_tokens": 3},
        input_tokens=3,
        output_tokens=4,
        total_tokens=7,
        cost=0.25,
        started_at=start,
        created_at=start,
        updated_at=start,
    )
    last = LLMCall(
        provider_name="provider",
        requested_model="requested",
        effective_model="effective",
        started_at=end,
        created_at=end,
        updated_at=end,
    )
    outside = LLMCall(
        provider_name="provider",
        requested_model="requested",
        effective_model="effective",
        started_at=end + timedelta(microseconds=1),
        created_at=end + timedelta(microseconds=1),
        updated_at=end + timedelta(microseconds=1),
    )
    db.add_all([first, last, outside])
    await db.commit()

    from sqlalchemy import select
    from app.connection import Connection
    from app.services import ServiceModel
    admin_tool = await db.scalar(select(ServiceModel).where(ServiceModel.code == "service"))
    assert admin_tool is not None
    ctx = McpToolContext(agent_id=agent.id, runtime="internal")
    with pytest.raises(PermissionError):
        await mcp_llm_call(ctx, str(first.id))
    with pytest.raises(PermissionError):
        await mcp_llm_calls(ctx, start, end, limit=2)
    connection = Connection(agent_id=agent.id, service_id=admin_tool.id, active=True)
    db.add(connection)
    await db.commit()
    from app.connection.facade import set_management_scope
    await set_management_scope(connection.id, "all", authorized=True)
    detail = json.loads(await mcp_llm_call(ctx, str(first.id)))
    ids = json.loads(await mcp_llm_calls(ctx, start, end, limit=2))
    connection.active = False
    await db.commit()
    with pytest.raises(PermissionError):
        await mcp_llm_call(ctx, str(first.id))
    with pytest.raises(PermissionError):
        await mcp_llm_calls(ctx, start, end, limit=2)

    assert detail["id"] == str(first.id)
    assert detail["request_messages"] == [{"role": "user", "content": "question"}]
    assert detail["reasoning"] == "reasoning"
    assert detail["tool_calls"][0]["id"] == "tool-1"
    assert detail["total_tokens"] == 7
    assert detail["work"]["id"] == str(work.id)
    assert detail["work"]["resource_uri"] == f"galaris://work/{work.id}"
    assert detail["work_uri"] == f"galaris://work/{work.id}"
    assert detail["owner"]["id"] == agent.id
    assert ids == [str(last.id), str(first.id)]


@pytest.mark.asyncio
async def test_inspection_ranges_require_timezone_order_and_bounded_limit() -> None:
    aware = datetime(2026, 7, 15, 8, 0, tzinfo=timezone.utc)

    with pytest.raises(ValueError, match="timezone"):
        await inspect_work_items(datetime(2026, 7, 15, 8, 0), aware)
    with pytest.raises(ValueError, match="earlier"):
        await inspect_llm_calls(aware + timedelta(hours=1), aware)
    with pytest.raises(ValueError, match="between 1 and 100"):
        await inspect_work_items(aware, aware, limit=101)
