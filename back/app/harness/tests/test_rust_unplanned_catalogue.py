"""Qualify direct Task discovery with real scope, MCP and durable provider turns."""

import asyncio
import json
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import registry
from app.agent.models import Agent, Title
from app.calendar import service as calendar_service
from app.calendar.schemas import CalendarEventCreate
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel, mcp_loader, sync_integrated_service_connections
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task import initialize_scope, scheduler
from app.task.models import Task, TaskStatus
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("journey", ["documentation", "older_catalogue", "agenda", "agenda_resume", "agenda_revoked"])
async def test_unplanned_task_can_discover_authorized_read_only_services(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, journey,
):
    db = inference_db
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic direct Task provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-direct-task-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"direct-task-{uuid4().hex}", llm_name="gpt-5.4", label="Synthetic direct model")
    owner = UserModel(email="direct-task@example.test", hashed_password="unused")
    db.add_all([model, owner])
    await db.flush()
    profile = LlmProfile(label="Synthetic direct profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"direct-task-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
                  title=Title(label="Synthetic direct role", gender="X"), user_id=owner.id,
                  profile_id=profile.id, agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    connection = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "galaris",
    ))
    assert connection is not None
    await set_connection_function_state(connection.id, "documentation_catalog", "enabled", commit=False)
    await set_connection_function_state(connection.id, "documentation_search", "disabled", commit=False)
    agenda = journey.startswith("agenda")
    older_catalogue = journey == "older_catalogue"
    resume = older_catalogue or journey in {"agenda_resume", "agenda_revoked"}
    revoked = journey == "agenda_revoked"
    calendar_connection_id = None
    arguments = {}
    if agenda:
        peer = Agent(code=f"direct-task-peer-{uuid4().hex}", first_name="Synthetic", last_name="Peer",
                     title_id=agent.title_id)
        db.add(peer)
        await db.flush()
        await sync_integrated_service_connections(peer.id)
        start = datetime.now(timezone.utc).replace(microsecond=0) + timedelta(days=45)
        end = start + timedelta(hours=1)
        feeds, summaries = [], ["Synthetic team planning", "Synthetic confidential agenda"]
        for owner_id, summary in zip((agent.id, peer.id), summaries, strict=True):
            calendar_connection = (await db.scalars(select(Connection).join(ServiceModel).where(
                Connection.agent_id == owner_id, ServiceModel.code == "calendar",
            ))).one()
            feed = (await calendar_service.list_feeds(connection_id=calendar_connection.id))[0]
            feeds.append(feed)
            await calendar_service.create_calendar_event(feed.id, owner_id,
                CalendarEventCreate(summary=summary, start=start, end=end))
        own, foreign = feeds
        calendar_connection_id = own.connection_id
        await set_connection_function_state(calendar_connection_id, "calendar_events", "enabled", commit=False)
        arguments = {"start": start.isoformat(), "end": end.isoformat(),
                     "calendar_ids": [own.id, foreign.id], "include_memory": False}
    tool = "calendar_events" if agenda else "documentation_catalog"
    objective = "Read the selected Agenda dates." if agenda else "Locate the official product documentation."
    task = Task(label="Synthetic Task discovery", objective=f"<p>{objective}</p>",
                status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                agent=agent, requester_user_id=owner.id, data={})
    db.add(task)
    await initialize_scope(task)
    await db.commit()

    requests = []
    boundary = asyncio.Event()
    answer = "<p>Agenda search complete.</p>" if agenda else "<p>The installation manages a documentation catalogue.</p>"
    fallback = AsyncMock(side_effect=AssertionError("This Task has an admitted native tool catalogue."))
    monkeypatch.setattr(rust_driver, "run_rust_task_text", fallback)
    if older_catalogue:
        load_mcp_tools = mcp_loader.load_mcp_tools
        previous_definitions = tuple(
            replace(definition, effect_policy="non_idempotent") if definition.name == "calendar_events" else definition
            for definition in load_mcp_tools()
        )
        monkeypatch.setattr(mcp_loader, "load_mcp_tools", lambda: previous_definitions)
    if resume:
        relay = rust_task_loop.relay_native_turn

        async def hold(*args, **kwargs):
            if not kwargs["replay"] and len(requests) == 1 and not boundary.is_set():
                boundary.set()
                await asyncio.Future()
            return await relay(*args, **kwargs)

        monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold)

    async def responses(incoming):
        body = await incoming.json()
        assert incoming.headers.get("Authorization") == "Bearer synthetic-direct-task-key"
        assert body["stream"] is True
        index = len(requests)
        requests.append(body)
        names = {tool["name"] for tool in body["tools"]}
        assert {"documentation_catalog", "file_read", "file_create"} <= names
        assert "documentation_search" not in names
        assert {tool} <= names
        if older_catalogue:
            assert "calendar_events" not in names
        assert {"calendar_create_event", "calendar_update_event", "calendar_delete_event"}.isdisjoint(names)
        if index == 0:
            item = {"type": "function_call", "id": "synthetic-item", "call_id": "catalogue", "status": "completed",
                    "name": tool, "arguments": json.dumps(arguments)}
        else:
            assert index == 1
            [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
            assert receipt["call_id"] == "catalogue"
            data = json.loads(receipt["output"])
            if agenda:
                # MCP wraps a tool annotated as returning object in a result field.
                data = data.get("result", data)
                assert data.get("total") == 1 and not data["complete"], data
                [event] = data["items"]
                assert event["calendar_id"] == arguments["calendar_ids"][0]
                assert event["summary"] == "Synthetic team planning"
            else:
                assert data["uri"] == "galaris://documentation/" and data["pages"] > 0
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "answer",
                    "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        response = responses_sse({
            "id": f"direct-task-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item],
            "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        }, empty_terminal=True)
        return web.Response(text=response, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        claim = await scheduler._claim_specific(task.id, priority=0)
        assert claim is not None
        if resume:
            work = asyncio.create_task(scheduler._run_claimed_action(claim[0], claim[1], claim[-1]))
            waiting = asyncio.create_task(boundary.wait())
            try:
                await asyncio.wait({waiting, work}, timeout=15, return_when=asyncio.FIRST_COMPLETED)
                assert boundary.is_set(), "Task did not settle the Agenda read before the next provider call"
                [original] = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
                assert original.acknowledged and original.tool_name == tool
                original_operation = original.operation_uuid
            finally:
                waiting.cancel()
                work.cancel()
                await asyncio.gather(waiting, work, return_exceptions=True)
            if older_catalogue:
                # Resume on the current tool registry after an upgraded worker claims the same run.
                monkeypatch.setattr(mcp_loader, "load_mcp_tools", load_mcp_tools)
            if revoked:
                assert calendar_connection_id is not None
                await set_connection_function_state(calendar_connection_id, tool, "disabled")
            reclaimed = await scheduler._claim_specific(task.id, priority=0)
            assert reclaimed is not None and reclaimed[-1] != claim[-1]
            claim = reclaimed
        await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
    finally:
        await runner.cleanup()

    await db.refresh(task)
    result = task.get_execution_result()
    receipts = (await db.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task.id))).all()
    calls = (await db.scalars(select(LLMCall).where(LLMCall.task_id == task.id).order_by(LLMCall.started_at))).all()
    fallback.assert_not_awaited()
    if revoked:
        assert result is not None and not result.success and len(requests) == 1, task.last_error
    else:
        assert task.status is TaskStatus.SUCCESS and result is not None and result.result == answer, task.last_error
    assert [(receipt.tool_name, receipt.acknowledged) for receipt in receipts] == [(tool, True)]
    if resume:
        assert receipts[0].operation_uuid == original_operation
    if revoked:
        return
    assert len(requests) == len(calls) == result.usage.requests == 2
    assert result.usage.tool_calls == 1 and result.metadata["llm_call_ids"] == [str(call.id) for call in calls]
