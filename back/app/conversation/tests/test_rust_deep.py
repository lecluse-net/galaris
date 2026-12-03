"""Deep Rust runs use the same durable Chat admission and approval flow."""

import asyncio
import builtins
import json
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from importlib.util import resolve_name
from textwrap import dedent
from uuid import uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select

from app.agent import registry
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import checkpoint_journal, deep, native_scheduler
from app.conversation.models import DeepEvent, DeepSubmission
from app.harness import rust_driver, rust_tool_turn
from app.harness.mcp_toolset import ExecutionEvidenceClient
from app.llm import LlmProfile, inference_reader, llm_call_service
from app.llm.models import LLMCall, LLMInference
from app.llm.provider_models import LLM, LLMProvider
from app.memory.models import MemoryItem
from app.messenger import Message, create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.services import ServiceModel, authorization, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.facade import answer_action
from core.database import get_db_session
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


def test_rust_deep_driver_loads_without_pydantic_ai():
    # Test the real driver factory in an interpreter without cached SDK modules.
    result = subprocess.run(
        [sys.executable, "-c", dedent("""
            import sys
            from importlib.abc import MetaPathFinder

            class WithoutPydanticAI(MetaPathFinder):
                def find_spec(self, fullname, path=None, target=None):
                    if fullname == "pydantic_ai" or fullname.startswith("pydantic_ai."):
                        raise ImportError("Unexpected SDK dependency: " + fullname)

            sys.meta_path.insert(0, WithoutPydanticAI())
            import app.conversation.deep
            from app.harness.rust_driver import create_driver

            assert create_driver().spec.deep_model_source == "galaris"
        """)],
        capture_output=True, text=True, timeout=30, check=False,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "scenario"), [
    ("openrouter", "approved"), ("deepseek", "denied"), ("deepseek", "stop_pending"),
    ("openrouter", "recover_receipt"), ("deepseek", "recover_unsubmitted"),
    ("openai-api", "approved"),
])
async def test_rust_deep_preserves_approval_queue_history_and_provider_admission(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, provider_code, scenario,
):
    chat = provider_code == "deepseek"
    contextual_writer = llm_call_service._persist_running_call

    async def require_native(call, *args, **options):
        assert call.deep_session_id is None, "Deep used the contextual provider reservation."
        return await contextual_writer(call, *args, **options)

    monkeypatch.setattr(llm_call_service, "_persist_running_call", require_native)

    def forbid_checkpoint_fallback(*_args):
        pytest.fail("Deep used the contextual checkpoint writer.")

    monkeypatch.setattr(checkpoint_journal, "seal_checkpoint", forbid_checkpoint_fallback)

    def forbid_policy_fallback(*_args):
        pytest.fail("Deep used the contextual checkpoint policy.")

    monkeypatch.setattr(deep, "assess_checkpoint", forbid_policy_fallback)
    monkeypatch.setattr(native_scheduler, "_fact", forbid_policy_fallback)
    monkeypatch.setattr(deep, "_admit_embedded_legacy", forbid_policy_fallback)
    monkeypatch.setattr(deep, "_claim_legacy", forbid_policy_fallback)
    monkeypatch.setattr(deep, "_heartbeat_legacy", forbid_policy_fallback)
    monkeypatch.setattr(rust_tool_turn, "_settle_legacy", forbid_policy_fallback)

    def forbid_provider_fallback(*_args):
        pytest.fail("Deep used the contextual provider replay lookup.")

    monkeypatch.setattr(inference_reader, "_legacy_replay_state", forbid_provider_fallback)
    asks = scenario in {"approved", "denied", "stop_pending"}
    db = inference_db
    agent, owner, _ = await _scope(db)
    await grant_privileges(db, owner.id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent.id)
    connection = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "memory",
    ))
    assert connection is not None
    await set_connection_function_state(connection.id, "memory_remember", "ask" if asks else "enabled", commit=False)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model = LLM(code=f"rust-deep-{uuid4().hex}", label="Synthetic Deep model",
                llm_name="gpt-5.4" if provider_code == "openai-api" else "deepseek-chat" if chat else "deepseek/deepseek-chat",
                provider=provider,
                cost_per_input_token=1, cost_per_output_token=2)
    db.add(model)
    await db.flush()
    profile = LlmProfile(label="Rust Deep native", text_standard_llm_id=model.id)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = rust_driver.RUST_HARNESS.code
    agent_id, owner_id, model_id = agent.id, owner.id, model.id
    await db.commit()
    room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
    assert room is not None
    room_id = room.id

    monkeypatch.setattr(rust_driver.settings, "APP_ENV", "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setitem(authorization._context_guards, "deep", deep._authorization_scope)
    signal = Signal("synthetic-rust-deep")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    # Other tests may already have loaded the SDK or a compatibility adapter.
    # Refuse cached imports too, and record attempts that discovery might swallow.
    sdk_imports: list[str] = []
    sdk_modules = {
        "pydantic_ai", "app.harness.runtime", "app.llm.legacy_inference",
        "app.llm.legacy_protocol_decoder", "app.llm.legacy_provider_profile",
    }
    import_module = builtins.__import__

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = globals.get("__package__") if globals else None
        module = resolve_name("." * level + name, package) if level and package else name
        requested = [module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))]
        for candidate in requested:
            if candidate in sdk_modules or candidate.startswith("pydantic_ai."):
                sdk_imports.append(candidate)
                raise ImportError("The Rust Deep submission must not import " + candidate)
        return import_module(name, globals, locals, fromlist, level)

    async def python_http(_transport, request):
        if request.method == "POST" and request.url.path.endswith("/embeddings"):
            query = json.loads(request.content)
            vector = [1.0] + [0.0] * (query.get("dimensions", 1536) - 1)
            return httpx.Response(200, json={"data": [{"embedding": vector} for _ in query["input"]]})
        assert request.method == "GET"
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    calls = []
    receipts = []
    tool_calls = []
    frozen = asyncio.Event()
    frozen_id = None
    invoke = ExecutionEvidenceClient.call_tool

    async def observed(self, name, arguments=None, **options):
        tool_calls.append(name)
        return await invoke(self, name, arguments, **options)

    monkeypatch.setattr(ExecutionEvidenceClient, "call_tool", observed)
    if scenario.startswith("recover_"):
        relay = rust_tool_turn.relay_native_turn

        async def hold(process, request, *, inference_id, replay, **options):
            nonlocal frozen_id
            if len(calls) == 1 and not replay and frozen_id is None:
                # The tool already has a durable receipt and the next inference
                # slot has been enrolled in the encrypted checkpoint.
                frozen_id = inference_id
                if scenario == "recover_receipt":
                    await relay(process, request, inference_id=inference_id, replay=replay, **options)
                frozen.set()
                await asyncio.Future()
            return await relay(process, request, inference_id=inference_id, replay=replay, **options)

        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold)

    objective = "  Remember the report format PDF.\n    Keep the preference precise.  "
    answer = "Synthetic request processed."
    followup = "Repeat the prior synthetic outcome."
    followup_answer = "Synthetic follow-up complete."
    predicate = "preferred_report_format"

    async def respond(request):
        body = await request.json()
        assert request.headers.get("Authorization") == "Bearer synthetic-key" and body["stream"] is True
        if provider_code == "openai-api":
            assert body["store"] is False and body["include"] == ["reasoning.encrypted_content"]
            assert all(tool["strict"] is False for tool in body.get("tools", []))
        history = body["messages"] if chat else body["input"]
        calls.append(body)
        prompt = history[-1].get("content", "") if history else ""
        tool = None
        if followup in prompt:
            if scenario != "stop_pending":
                assert objective in [item.get("content") for item in history] and answer in json.dumps(history)
            text = followup_answer
        elif len(calls) == 1:
            offered = {item["function"]["name"] if chat else item["name"] for item in body["tools"]}
            assert "memory_remember" in offered and objective == prompt
            tool = ("memory_remember", "remember-1", json.dumps({"fact": {"predicate": predicate, "value": "pdf"}}))
            text = ""
        else:
            if chat:
                [receipt] = [item for item in history if item.get("role") == "tool"]
                assert receipt["tool_call_id"] == "remember-1"
                receipts.append(json.loads(receipt["content"]))
            else:
                [receipt] = [item for item in history if item.get("type") == "function_call_output"]
                assert receipt["call_id"] == "remember-1"
                receipts.append(json.loads(receipt["output"]))
            text = answer
        if chat:
            wire = chat_completions_sse(body["model"], text=text, tool=tool, reasoning="Synthetic reasoning.")
        else:
            item = ({"type": "function_call", "status": "completed", "id": "tool-item", "call_id": tool[1],
                     "name": tool[0], "arguments": tool[2]} if tool else
                    {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                     "content": [{"type": "output_text", "annotations": [], "text": text}]})
            wire = responses_sse({
                "id": f"deep-{len(calls)}", "object": "response", "model": body["model"], "created_at": 1,
                "status": "completed", "output": [item],
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            })
        return web.Response(text=wire, content_type="text/event-stream")

    async def post(text):
        async with get_db_session():
            return await native_facade.publish_internal_message(
                user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=text,
                release_request_transaction=True,
            )

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", require_native_import)
        async with asyncio.timeout(35):
            assert await post(f"@deep {objective}") is not None
            claim = await deep._claim()
            assert claim is not None
            submission_id = claim.submission
            work = asyncio.create_task(deep._run(*claim))
            resumed = None
            if asks:
                await work
                async with get_db_session() as observer:
                    item = await observer.get(DeepSubmission, submission_id)
                    assert item.state == "waiting_approval" and item.lease_token is None
                    context_key = f"deep:{item.session_id}:submission:{submission_id}"
                    [approval] = list(await observer.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == context_key,
                    )))
                    approval_id = approval.id
                assert await post(followup) is not None
                assert await deep._claim() is None
                if scenario == "stop_pending":
                    async with get_db_session():
                        assert await deep.stop_deep_submission(room_id, submission_id)
                else:
                    async with get_db_session():
                        assert await answer_action(approval_id, user_id=owner_id, approved=scenario == "approved")
                    assert await deep._wake_authorization_context(agent_id, context_key)
            else:
                await frozen.wait()
                if scenario == "recover_receipt":
                    async with get_db_session() as observer:
                        item = await observer.get(DeepSubmission, submission_id)
                        lost_lease = item.lease_token
                        item.lease_until = datetime.now(timezone.utc) - timedelta(seconds=1)
                    resumed = await deep._claim()
                    assert resumed is not None
                    assert (resumed.submission, resumed.room) == (claim.submission, claim.room)
                    assert resumed.lease != claim.lease
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled()
                async with get_db_session() as observer:
                    item = await observer.get(DeepSubmission, submission_id)
                    if scenario == "recover_receipt":
                        assert item.state == "running" and item.lease_token != lost_lease
                    else:
                        assert item.state == "queued"
                    assert (await observer.get(LLMInference, frozen_id) is not None) == (scenario == "recover_receipt")

            if scenario != "stop_pending":
                resumed = resumed or await deep._claim()
                assert resumed is not None
                assert (resumed.submission, resumed.room) == (claim.submission, claim.room)
                assert resumed.lease != claim.lease
                await deep._run(*resumed)
            if scenario in {"approved", "denied", "stop_pending"}:
                queued = await deep._claim()
                assert queued is not None and queued[0] != submission_id
                await deep._run(*queued)
        async with get_db_session() as observer:
            item = await observer.get(DeepSubmission, submission_id)
            assert item.state == ("cancelled" if scenario == "stop_pending" else "completed")
            checkpoint = json.loads(get_encryption_service().decrypt(item.encrypted_checkpoint))
            assert checkpoint["runtime_run_id"] == str(submission_id)
            assert checkpoint["driver_code"] == rust_driver.RUST_HARNESS.code
            inspect = checkpoint_journal.inspect_deep_checkpoint
            bound = inspect(item.encrypted_checkpoint, checkpoint["driver_code"], submission_id, item.session_id)
            assert bound["assessment"]["state"] == "safe"
            assert set(bound) == {"status", "assessment"}
            other_session = inspect(item.encrypted_checkpoint, checkpoint["driver_code"], submission_id, uuid4())
            assert other_session["assessment"]["state"] == "unsafe"
            assert not inspect(item.encrypted_checkpoint, checkpoint["driver_code"], uuid4(), item.session_id)
            memories = list(await observer.scalars(select(MemoryItem.id).where(
                MemoryItem.owner_agent_id == agent_id,
                MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == predicate,
            )))
            assert len(memories) == int(scenario not in {"denied", "stop_pending"})
            ledger = list(await observer.scalars(select(LLMCall).where(
                LLMCall.deep_submission_id == submission_id, LLMCall.llm_id == model_id,
            )))
            assert len(ledger) == (1 if scenario == "stop_pending" else 2)
            assert all(call.deep_session_id == item.session_id and call.task_id is None and call.conversation_round_id is None
                       and call.status == "completed" for call in ledger)
            outputs = list(await observer.scalars(select(Message.text).where(
                Message.metadata_["deep_submission"].astext == str(submission_id),
            )))
            assert outputs == ([] if scenario == "stop_pending" else [answer])
            events = list(await observer.scalars(select(DeepEvent).where(DeepEvent.submission_id == submission_id)))
            if scenario != "stop_pending":
                # Recovery can suppress a duplicate live delta, while Messenger
                # still commits exactly one terminal response.
                assert sum(answer in str(event.payload) for event in events) <= 1
                if scenario == "denied":
                    assert receipts[0].get("authorization_status") == "denied"
                else:
                    assert receipts[0].get("memory_id") == str(memories[0])
            if scenario == "stop_pending":
                assert (await observer.get(ActionAuthorization, approval_id)).status == "invalidated"
            if frozen_id is not None:
                assert (await observer.get(LLMInference, frozen_id)).status == "completed"
        assert len(calls) == (2 if scenario == "stop_pending" or scenario.startswith("recover_") else 3)
        assert tool_calls == ["memory_remember"] * (2 if scenario == "approved" else 1)
        assert not sdk_imports
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
