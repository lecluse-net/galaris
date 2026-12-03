"""Verify Task approval, live snapshot binding and the prepared dispatch fence."""

import asyncio
import json
from uuid import uuid4

import httpx
import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import registry
from app.agent.models import Agent, Title
from app.browser import mcp as browser_mcp
from app.browser import service as browser_service
from app.browser.service import BrowserExecutor
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.harness import rust_driver, rust_task_effects, rust_task_loop
from app.llm import LlmProfile
from app.llm.provider_models import LLM, LLMProvider
from app.services import ServiceModel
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
@pytest.mark.parametrize(("tool", "scenario"), [
    (tool, scenario) for tool in ("browser_navigate", "browser_scroll")
    for scenario in ("approved", "changed", "acknowledged", "unknown")
] + [("browser_scroll", "enabled"), ("browser_navigate", "older_manifest"),
      ("browser_navigate", "receipt_replayed"), ("browser_navigate", "missing_view")])
async def test_prepared_browser_action_has_a_tracked_fence(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, tool, scenario,
):
    db = inference_db
    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == "openai-api"))
    if provider is None:
        provider = LLMProvider(name="Synthetic prepared-tool provider", catalog_code="openai-api")
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-browser-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"prepared-tool-{uuid4().hex}", llm_name="gpt-5.4", label="Synthetic browser chooser")
    owner = UserModel(email="prepared-browser@example.test", hashed_password="unused")
    db.add_all([owner, model])
    await db.flush()
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    profile = LlmProfile(label="Synthetic browser profile", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent = Agent(code=f"prepared-tool-{uuid4().hex}", first_name="Synthetic", last_name="Reader",
                  title=Title(label="Synthetic reader", gender="X"), user_id=owner.id,
                  profile_id=profile.id, agent_driver=rust_driver.RUST_HARNESS.code)
    db.add(agent)
    await db.flush()
    browser_id = await db.scalar(select(ServiceModel.id).where(ServiceModel.code == "browser"))
    assert browser_id is not None
    connection = Connection(agent_id=agent.id, service_id=browser_id, active=True)
    db.add(connection)
    await db.flush()
    if scenario != "enabled":
        await set_connection_function_state(connection.id, tool, "ask", commit=False)
    skill = await skill_service.get_by_code("galaris")
    await skill_service.set_agent_authorization(skill.id, agent.id, "disabled")
    destination = "https://example.test/synthetic-manual"
    action = tool.removeprefix("browser_")
    action_arguments = {"url": destination} if action == "navigate" else {"delta_y": 240}
    plan_tools = [tool, "browser_scroll"] if scenario == "older_manifest" else [tool]
    task = Task(label="Read the synthetic manual", objective="<p>Inspect the manual in the assigned browser view.</p>",
                status=TaskStatus.DISPATCH, forced_route="EXEC", forced_effort="standard",
                agent=agent, requester_user_id=owner.id, data={"plan_tools": plan_tools})
    db.add(task)
    await initialize_scope(task)
    task_id, agent_id, owner_id = task.id, agent.id, owner.id
    await db.commit()

    session = "synthetic-assigned-view"
    snapshot = {"session_id": session, "url": "https://example.test/index", "revision": 1}
    calls = []
    mutations = []
    preparation = []
    cleanup = []
    after_effect = asyncio.Event()
    replay_saved_content = scenario in {"receipt_replayed", "missing_view"}
    view_available = True
    approval_id = None
    page = "Synthetic manual page"
    answer = "<p>The browser action was handled.</p>"

    async def sidecar(request):
        body = json.loads(await request.aread())
        assert body["owner"] == {"agent_id": agent_id, "task_id": str(task_id)}
        if request.url.path == "/v1/close-owner":
            cleanup.append(body["owner"])
            # A stopped worker may not be able to release its sidecar view.
            return httpx.Response(200, json={"closed": 0 if replay_saved_content else 1})
        assert request.url.path == "/v1/action" and body["session_id"] == session
        if body["action"] == "inspect":
            preparation.append(dict(snapshot))
            if not view_available:
                return httpx.Response(404, json={"error": {"code": "session_not_found"}})
            return httpx.Response(200, json=snapshot)
        assert body["action"] == action
        assert {key: body[key] for key in action_arguments} == action_arguments
        assert body["expected_snapshot"] == snapshot
        async with get_db_session() as observe:
            [claim] = list(await observe.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
            assert claim.tool_name == tool and not claim.acknowledged
            if approval_id is not None:
                approval = await observe.get(ActionAuthorization, approval_id)
                assert approval is not None and approval.status == "executing"
        mutations.append(action)
        if scenario == "unknown":
            after_effect.set()
            await asyncio.Future()
        snapshot["revision"] = 2
        if action == "navigate":
            snapshot["url"] = destination
        return httpx.Response(200, json={"session_id": session,
            "url": snapshot["url"], "title": "Synthetic manual",
            "revision": 2, "content": page, "start": 0, "end": len(page), "total": len(page), "truncated": False})

    browser_client = BrowserExecutor(
        base_url="http://sidecar.invalid", token="synthetic", transport=httpx.MockTransport(sidecar),
    )
    monkeypatch.setattr(browser_mcp, "browser_executor", browser_client)
    monkeypatch.setattr(browser_service, "browser_executor", browser_client)
    if scenario == "acknowledged":
        settle = rust_task_loop.settle_task_tool

        async def hold_before_task_receipt(*args, **kwargs):
            disposition = await settle(*args, **kwargs)
            if mutations and not after_effect.is_set():
                after_effect.set()
                await asyncio.Future()
            return disposition

        monkeypatch.setattr(rust_task_loop, "settle_task_tool", hold_before_task_receipt)
    if replay_saved_content:
        relay = rust_task_loop.relay_native_turn

        async def hold_before_task_terminal(*args, **kwargs):
            result = await relay(*args, **kwargs)
            if not kwargs["replay"] and len(calls) == 2 and not after_effect.is_set():
                after_effect.set()
                await asyncio.Future()
            return result

        monkeypatch.setattr(rust_task_loop, "relay_native_turn", hold_before_task_terminal)

    async def responses(incoming):
        body = await incoming.json()
        assert incoming.headers.get("Authorization") == "Bearer synthetic-browser-key"
        offered = {tool["name"] for tool in body.get("tools", [])}
        assert offered == {tool}
        index = len(calls)
        calls.append(body)
        if index == 0:
            item = {"type": "function_call", "id": "prepared-wire-item", "call_id": "action", "status": "completed",
                    "name": tool, "arguments": json.dumps({"session_id": session, **action_arguments, "output": "content"})}
        else:
            assert index == 1
            [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
            assert receipt["call_id"] == "action"
            assert (page in receipt["output"]) is (scenario not in {"changed", "acknowledged"})
            if scenario == "acknowledged":
                assert json.loads(receipt["output"])["status"] == "acknowledged"
            item = {"type": "message", "role": "assistant", "status": "completed", "id": "answer",
                    "content": [{"type": "output_text", "text": answer, "annotations": []}]}
        wire = responses_sse({
            "id": f"prepared-response-{index}", "object": "response", "model": body["model"], "created_at": 1,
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
            with monkeypatch.context() as previous:
                if scenario == "older_manifest":
                    # The prior release could offer navigation but not scroll.
                    previous.setattr(rust_task_loop, "PREPARED_BROWSER_TOOLS", frozenset({tool}))
                    previous.setattr(rust_task_effects, "PREPARED_BROWSER_TOOLS", frozenset({tool}))
                await run_task()
            if scenario != "enabled":
                async with get_db_session() as observe:
                    waiting = await observe.get(Task, task_id)
                    assert waiting is not None and waiting.paused and waiting.status is TaskStatus.DISPATCH, waiting.last_error
                    assert not mutations and not cleanup and len(preparation) == 1 and len(calls) == 1
                    assert not list(await observe.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
                    [approval] = list(await observe.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"task:{task_id}",
                    )))
                    approval_id = approval.id
                    assert approval.capability_name == tool and approval.status == "pending"
                    assert await answer_action(approval_id, user_id=owner_id, approved=True)
                assert await wake_authorization_context(agent_id, f"task:{task_id}")
                if scenario == "changed":
                    snapshot["revision"] = 2
                if replay_saved_content or scenario in {"acknowledged", "unknown"}:
                    active = asyncio.create_task(run_task())
                    effect = asyncio.create_task(after_effect.wait())
                    try:
                        finished, _ = await asyncio.wait({active, effect}, return_when=asyncio.FIRST_COMPLETED)
                        assert effect in finished
                    finally:
                        active.cancel()
                        effect.cancel()
                        await asyncio.gather(active, effect, return_exceptions=True)
                if scenario == "missing_view":
                    view_available = False
                await run_task()
        assert len(preparation) == (3 if replay_saved_content else 1 if scenario == "enabled" else 2)
        assert mutations == ([] if scenario == "changed" else [action])
        assert cleanup
        async with get_db_session() as observe:
            saved = await observe.get(Task, task_id)
            assert saved is not None
            receipts = list(await observe.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
            if scenario == "enabled":
                assert not list(await observe.scalars(select(ActionAuthorization.id).where(
                    ActionAuthorization.context_key == f"task:{task_id}",
                )))
            if scenario == "unknown":
                assert saved.status is TaskStatus.ERROR and "outcome is unknown" in saved.last_error
                assert len(calls) == 1 and [receipt.acknowledged for receipt in receipts] == [False]
            elif scenario == "missing_view":
                assert saved.status is TaskStatus.ERROR and "receipt is no longer available" in saved.last_error
                assert len(calls) == 2 and [receipt.acknowledged for receipt in receipts] == [True]
            else:
                assert saved.status is TaskStatus.SUCCESS, saved.last_error
                assert saved.get_execution_result().result == answer and len(calls) == 2
                assert [receipt.acknowledged for receipt in receipts] == ([] if scenario == "changed" else [True])
    finally:
        await runner.cleanup()
