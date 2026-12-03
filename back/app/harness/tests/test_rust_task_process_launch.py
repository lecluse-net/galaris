"""Exercise approved Process admission and a reply lost before Task settlement."""

import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import registry
from app.agent.models import Agent, Title
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_loop
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.process import process_service
from app.process.models import ProcessDefinition, ProcessRun, ProcessStartJob
from app.process.schemas import EngineStartResult
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action, wake_authorization_context
from app.services.models import TaskMcpReceipt
from app.skill import skill_service
from app.task import initialize_scope, scheduler
from app.task.models import Task, TaskStatus
from core.database import get_db_session
from core.user import UserModel
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize("lose_acknowledgement", [False, True])
async def test_selected_process_launch_reuses_the_original_owned_run(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, lose_acknowledgement,
):
    db = inference_db
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic process choice provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-process-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"process-launch-{uuid4().hex}", llm_name="gpt-5.4", label="Synthetic chooser")
    owner = UserModel(email="process-launch-owner@example.test", hashed_password="unused")
    service_code = f"synthetic-workflow-{uuid4().hex[:8]}"
    process_engine = ServiceModel(code=service_code, label="Synthetic workflow engine", connection_schema={})
    db.add_all([owner, model, process_engine])
    await db.flush()
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    profile = LlmProfile(label="Synthetic process profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"process-launch-{uuid4().hex}", first_name="Synthetic", last_name="Agent",
                  title=Title(label="Synthetic workflow role", gender="X"), user_id=owner.id,
                  profile_id=profile.id, agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    await sync_integrated_service_connections(agent.id)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    process_service_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "process"))
    assert process_service_id is not None
    process_connection = await db.scalar(select(Connection).where(
        Connection.agent_id == agent.id, Connection.service_id == process_service_id,
    ))
    if process_connection is None:
        process_connection = Connection(agent_id=agent.id, service_id=process_service_id, active=True)
        db.add(process_connection)
        await db.flush()
    await set_connection_function_state(process_connection.id, "process_start", "ask", commit=False)
    workflow = "synthetic-onboarding"
    definition = ProcessDefinition(agent_id=agent.id, service_id=process_engine.id,
                                   label="Synthetic onboarding", engine_process_id=workflow)
    task = Task(label="Start synthetic onboarding", objective="<p>Start the assigned synthetic onboarding Process.</p>",
                status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                agent=agent, requester_user_id=owner.id, data={"plan_tools": ["process_start"]})
    db.add_all([definition, task])
    await initialize_scope(task)
    task_id, agent_id, owner_id = task.id, agent.id, owner.id
    await db.commit()
    engine = SimpleNamespace(prepare_input=AsyncMock(side_effect=lambda _agent, _workflow, payload: payload),
        start_run=AsyncMock(return_value=EngineStartResult(accepted=True, engine_run_id="synthetic-onboarding-receipt")),
        start_timeout_seconds=5)
    monkeypatch.setitem(process_service.registry._engines, service_code, engine)

    admitted = asyncio.Event()
    start = process_service.start_process
    process_invocations = []

    async def observe_admission(**kwargs):
        response = await start(**kwargs)
        process_invocations.append(response.run_id)
        return response

    monkeypatch.setattr(process_service, "start_process", observe_admission)
    if lose_acknowledgement:
        settle = rust_task_loop.settle_task_tool

        async def hold_before_task_receipt(*args, **kwargs):
            disposition = await settle(*args, **kwargs)
            if len(process_invocations) == 1 and not admitted.is_set():
                admitted.set()
                await asyncio.Future()
            return disposition

        monkeypatch.setattr(rust_task_loop, "settle_task_tool", hold_before_task_receipt)
    requests = []
    receipts = []
    answer = "<p>The assigned onboarding Process was queued.</p>"

    async def responses(incoming):
        body = await incoming.json()
        assert incoming.headers.get("Authorization") == "Bearer synthetic-process-key"
        assert body["stream"] is True
        index = len(requests)
        requests.append(body)
        names = {tool["name"] for tool in body["tools"]}
        assert "process_start" in names and "process_analyze_run" not in names
        if index == 0:
            assert workflow in json.dumps(body["input"]) or workflow in body.get("instructions", "")
            item = {"type": "function_call", "id": "synthetic-launch", "call_id": "launch", "status": "completed",
                    "name": "process_start", "arguments": json.dumps({"workflow_id": workflow,
                                                                       "input": {"department": "synthetic"}})}
        else:
            assert index == 1
            [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
            assert receipt["call_id"] == "launch"
            receipts.append(json.loads(receipt["output"]))
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "answer",
                    "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        wire = responses_sse({
            "id": f"launch-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item], "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12},
        }, empty_terminal=True)
        return web.Response(text=wire, content_type="text/event-stream")

    async def run_task():
        claim = await scheduler._claim_specific(task_id, priority=0)
        assert claim is not None
        await scheduler._run_claimed_action(claim[0], claim[1], claim[-1])

    server = web.Application()
    server.router.add_post("/v1/responses", responses)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with asyncio.timeout(30):
            await run_task()
            async with get_db_session() as observe:
                waiting = await observe.get(Task, task_id)
                assert waiting is not None and waiting.paused and waiting.status is TaskStatus.DISPATCH, waiting.last_error
                assert waiting.lease_token is None
                assert not list(await observe.scalars(select(ProcessRun).where(ProcessRun.task_id == task_id)))
                assert not list(await observe.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
                [approval] = list(await observe.scalars(select(ActionAuthorization).where(
                    ActionAuthorization.context_key == f"task:{task_id}",
                )))
                assert approval.capability_name == "process_start" and approval.status == "pending"
                approval_id = approval.id
                assert await answer_action(approval_id, user_id=owner_id, approved=True)
            assert await wake_authorization_context(agent_id, f"task:{task_id}")
            if lose_acknowledgement:
                work = asyncio.create_task(run_task())
                pending = asyncio.create_task(admitted.wait())
                try:
                    done, _ = await asyncio.wait({pending, work}, return_when=asyncio.FIRST_COMPLETED)
                    assert pending in done
                finally:
                    work.cancel()
                    pending.cancel()
                    await asyncio.gather(work, pending, return_exceptions=True)
                async with get_db_session() as observe:
                    [claim] = list(await observe.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
                    assert claim.acknowledged
                    assert len(requests) == 1
            await run_task()
        async with get_db_session() as observe:
            saved = await observe.get(Task, task_id)
            assert saved is not None and saved.status is TaskStatus.SUCCESS, saved.last_error
            result = saved.get_execution_result()
            assert result is not None and result.result == answer
            [run] = list(await observe.scalars(select(ProcessRun).where(ProcessRun.task_id == task_id)))
            assert str(run.id) == receipts[0]["run_id"] and process_invocations == [run.id]
            assert run.launch_snapshot["authorization_permit"] == str(approval_id)
            assert await observe.scalar(select(ProcessStartJob.id).where(ProcessStartJob.run_id == run.id)) is not None
            ledger = list(await observe.scalars(select(LLMCall).where(LLMCall.task_id == task_id)))
            assert len(requests) == len(ledger) == result.usage.requests == 2
            assert result.usage.tool_calls == 1 and len({call.agent_run_id for call in ledger}) == 1
        engine.start_run.assert_not_awaited()
        assert await process_service.process_start_jobs(engine_code=service_code) == 1
        engine.start_run.assert_awaited_once()
        assert "task_tool_operation" not in engine.start_run.await_args.args[2].launch_snapshot
        assert await process_service.process_start_jobs(engine_code=service_code) == 0
    finally:
        await runner.cleanup()
