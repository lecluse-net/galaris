"""Ordinary Chat turns preserve the mounted tool, approval and inference boundaries."""

import asyncio
import builtins
import json
from unittest.mock import AsyncMock, Mock
from uuid import UUID, uuid4

import httpx
import httpx2
import pytest
from aiohttp import web
from sqlalchemy import select, update

from app.agent import DispatchDecision, DispatchResult
from app.agent.contracts import AgentRunCheckpoint, ConversationWorkAnalysis
from app.agent.models import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import controller, facade, scheduler, service
from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
from app.conversation.models import ConversationProcessLink, ConversationRound, ConversationRoundMessage
from app.conversation.service import claim_next_round
from app.conversation.tests.process_fixtures import workflow
from app.document import document_service
from app.harness import conversation as harness, rust_tool_turn
from app.harness.contracts import RUST_HARNESS_CODE
from app.harness.mcp_toolset import ExecutionEvidenceClient
from app.harness.rust_skills import LOAD_SKILL, SKILL_TOOLS
from app.llm import LLMCallPurpose, LlmProfile, call_admission, llm_call_service
from app.llm.models import LLMCall
from app.llm import provider_catalog
from app.llm.provider_models import LLM, LLMProvider
from app.memory.models import MemoryItem
from app.messenger import Message, create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.models import Interaction
from app.messenger.service import handle_incoming
from app.process import registry as process_registry
from app.process.models import ProcessRun
from app.process.native_engine import NativeProcessEngine
from app.services import ServiceModel, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.authorization_notifications import deliver_authorization_notifications
from app.services.facade import MountedAgentMcp, answer_action, read_committed_conversation_authorization, wake_authorization_context
from app.task.models import Task, TaskAttempt, TaskStatus
from core import settings
from core.database import get_db_session
from core.params import runtime_settings
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges

from .standalone_site import configure_empty_normal_chat


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "scenario"), [
    ("openrouter", "approved"), ("deepseek", "denied"), ("deepseek", "restart_after_receipt"),
    ("fireworks", "restart_after_receipt"),
    ("groq", "plain"), ("groq", "restart_after_receipt"),
    ("nvidia", "plain"), ("nvidia", "restart_after_receipt"),
    ("huggingface", "plain"), ("huggingface", "restart_after_receipt"),
    ("mammouth", "plain"), ("mammouth", "restart_after_receipt"),
    ("test-private-chat", "plain"), ("test-private-chat", "restart_after_receipt"),
    ("test-private-chat", "fallback_first"), ("test-private-chat", "fallback_private_pair"),
    ("deepseek", "restart_without_receipt"), ("example.native-provider", "approved"), ("deepseek", "invented_turn"),
    ("openrouter", "invented_turn"), ("openrouter", "process_mounted"), ("deepseek", "process_mounted"),
    ("openrouter", "process_approved"), ("deepseek", "process_denied"),
    ("deepseek", "process_restart"),
    ("openrouter", "fallback_first"), ("deepseek", "fallback_after_approval"),
    ("deepseek", "fallback_budget"), ("openrouter", "fallback_stream_interrupted"),
    ("openai-api", "approved"), ("openai-api", "fallback_after_approval"), ("openrouter", "fallback_to_openai"),
])
async def test_ordinary_rust_chat_reconciles_its_native_tool_and_approval(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, provider_code, scenario,
):
    await _exercise(inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, provider_code, scenario)


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "plain", "approved", "denied", "process_restart", "restart_without_receipt", "restart_catalog_drift", "restart_new_pending",
    "external_catalog", "old_checkpoint", "older_attempt", "fallback_after_approval",
])
async def test_production_local_chat_admits_only_a_fresh_historical_driver(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, scenario,
):
    await _exercise(inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
                    "openai-api", scenario, chat_context=attachment_context)


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", ["plain", "restart_after_receipt", "older_attempt"])
async def test_production_groq_chat_keeps_the_local_catalogue_and_its_receipts(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, scenario,
):
    await _exercise(inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
                    "groq", scenario, chat_context=attachment_context)


@pytest.mark.asyncio
@pytest.mark.parametrize(("provider_code", "model_name", "effort", "revoke"), [
    ("mistral", "mistral-small-latest", None, False),
    ("anthropic-api", "claude-sonnet-4-6", "none", False),
    ("anthropic-api", "claude-sonnet-4-6", "none", True),
])
async def test_production_direct_chat_keeps_serial_local_read_receipts(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, chat_completions_sse,
    provider_code, model_name, effort, revoke,
):
    ctx = attachment_context
    agent_id, room_id = ctx["agent_id"], ctx["room_id"]
    title = "Synthetic kite inventory"
    chapter = "The archive has three striped kites."
    answer = "The synthetic inventory records three striped kites."
    tool_names = ["file_info", "file_read"]
    db = inference_db
    agent = await db.get(Agent, agent_id)
    assert agent is not None
    await configure_empty_normal_chat(db, agent_id)
    account_id = await db.scalar(select(Connection.id).join(ServiceModel, Connection.service_id == ServiceModel.id).where(
        Connection.agent_id == agent_id, Connection.active.is_(True), ServiceModel.code == "file_sharing",
    ))
    assert account_id is not None
    for name in tool_names:
        await set_connection_function_state(account_id, name, "enabled", commit=False)
    document = await document_service.create_document(owner_agent_id=agent_id, title=title,
                                                      content=f"<p>{chapter}</p>", task_id=None)
    uri = f"document://{document.id}"
    await db.execute(update(LlmProfile).where(LlmProfile.is_default_fallback.is_(True)).values(is_default_fallback=False))
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic direct Chat", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}/v1"
    provider.is_active = True
    provider.api_key = get_encryption_service().encrypt("synthetic-local-chat-key")
    model = LLM(code=f"local-chat-direct-{uuid4().hex}", label="Synthetic direct Chat", llm_name=model_name, provider=provider)
    db.add(model)
    await db.flush()
    profile = LlmProfile(label="Direct historical Chat", text_low_llm_id=model.id, text_low_reasoning_effort=effort)
    db.add(profile)
    await db.flush()
    agent.agent_driver = "internal"
    agent.profile_id = profile.id
    model_id = model.id
    await db.commit()

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    signal = Signal("synthetic-direct-chat-local-reads")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(controller, "run", harness.HarnessConversationController().run)
    compatibility = AsyncMock(side_effect=RuntimeError("The historical SDK Chat engine was selected."))
    monkeypatch.setattr(harness, "build_conversation_toolset", compatibility)
    monkeypatch.setattr(harness, "create_agent", AsyncMock(side_effect=AssertionError("Chat opened the SDK.")))
    real_http = httpx.AsyncHTTPTransport.handle_async_request
    real_http2 = httpx2.AsyncHTTPTransport.handle_async_request

    async def require_native_wire(transport, request):
        if request.url.port == unused_tcp_port and request.url.path.endswith("/chat/completions"):
            pytest.fail("The Rust Chat fell back to Python provider HTTP.")
        return await (real_http2 if isinstance(transport, httpx2.AsyncHTTPTransport) else real_http)(transport, request)

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", require_native_wire)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", require_native_wire)
    calls = []
    actual_tool = ExecutionEvidenceClient.call_tool

    async def observe_tool(self, name, arguments=None, **options):
        calls.append((name, arguments))
        return await actual_tool(self, name, arguments, **options)

    monkeypatch.setattr(ExecutionEvidenceClient, "call_tool", observe_tool)
    read_receipt_committed = asyncio.Event()
    checkpoint_save = RoundCheckpointWriter.save

    async def stop_after_first_receipt(self, checkpoint):
        await checkpoint_save(self, checkpoint)
        seen = checkpoint.data.get("effects", [])
        if (not read_receipt_committed.is_set() and "rust_tool_turn" in checkpoint.data
                and len(seen) == 1 and seen[0]["status"] == "completed"):
            read_receipt_committed.set()
            await asyncio.Future()

    monkeypatch.setattr(RoundCheckpointWriter, "save", stop_after_first_receipt)
    requests = []

    async def respond(request):
        body = await request.json()
        assert body["model"] == model_name and request.headers["Authorization"] == "Bearer synthetic-local-chat-key"
        assert request.path == "/v1/chat/completions" and body["stream"] is True
        assert {tool["function"]["name"] for tool in body["tools"]} == set(tool_names)
        index = len(requests)
        requests.append(body)
        receipts = [item for item in body["messages"] if item["role"] == "tool"]
        assert [item["tool_call_id"] for item in receipts] == [f"read-{i}" for i in range(index)]
        if index:
            assert title in receipts[0]["content"]
        if index == 2:
            assert chapter in receipts[1]["content"]
            wire = chat_completions_sse(model_name, text=answer)
        else:
            assert index < 2
            wire = chat_completions_sse(model_name, tool=(tool_names[index], f"read-{index}", json.dumps({"uri": uri})))
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()

    async def start():
        async with get_db_session():
            round_ = await claim_next_round("synthetic-direct-chat")
            assert round_ is not None and round_.lease_token is not None and round_.driver_code == "internal"
            return round_.id, asyncio.create_task(scheduler._execute(round_.id, round_.lease_token))

    worker = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        response = await ctx["client"].post(f"/api/chat/rooms/{room_id}/messages", headers=ctx["headers"], json={
            "client_message_id": str(uuid4()), "text": f"Read the inventory metadata and content of {uri}.",
        })
        assert response.status_code == 201, response.text
        async with asyncio.timeout(25):
            round_id, worker = await start()
            boundary = asyncio.create_task(read_receipt_committed.wait())
            try:
                await asyncio.wait({boundary, worker}, return_when=asyncio.FIRST_COMPLETED)
                async with get_db_session() as observer:
                    saved = await observer.get(ConversationRound, round_id)
                    assert saved is not None
                    assert read_receipt_committed.is_set(), saved.last_error
                    assert saved.encrypted_checkpoint is not None and not saved.effect_started
                    sealed = await asyncio.to_thread(read_checkpoint_payload, saved.encrypted_checkpoint)
                    assert sealed["data"]["rust_tool_turn"]["production_local"] is True
                    [effect] = sealed["data"]["effects"]
                    assert effect["status"] == "completed" and effect["effect_policy"] == "read"
            finally:
                boundary.cancel()
                await asyncio.gather(boundary, return_exceptions=True)
            assert len(requests) == 1 and [name for name, _ in calls] == ["file_info"]
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)
            assert worker.cancelled()
            if revoke:
                async with get_db_session():
                    await set_connection_function_state(account_id, "file_read", "disabled")
            resumed_id, worker = await start()
            assert resumed_id == round_id
            await worker
            if revoke:
                # The hosted scheduler may reconsider a frozen failure within
                # its normal retry budget. Even those retries cannot open a
                # provider request or call the tool from the old catalogue.
                for _ in range(service.MAX_FAILURES - 1):
                    async with get_db_session() as observer:
                        failed = await observer.get(ConversationRound, round_id)
                        assert failed is not None and failed.status == "FROZEN" and not failed.effect_started
                        assert "catalogue changed" in (failed.last_error or "")
                    resumed_id, worker = await start()
                    assert resumed_id == round_id
                    await worker
        compatibility.assert_not_awaited()
        async with get_db_session() as observer:
            saved = await observer.get(ConversationRound, round_id)
            assert saved is not None and saved.driver_code == "internal" and saved.effect_started == (not revoke)
            journals = list(await observer.scalars(select(LLMCall).where(
                LLMCall.conversation_round_id == round_id, LLMCall.purpose == LLMCallPurpose.CONVERSATION_TEXT,
            ).order_by(LLMCall.started_at)))
            assert len(journals) == len(requests) == (1 if revoke else 3)
            assert all(call.status == "completed" and call.llm_id == model_id and call.provider_code == provider_code
                       and call.requester_user_id == ctx["user_id"] and not call.fallback_reason for call in journals)
            output = list(await observer.scalars(select(Message.text).join(ConversationRoundMessage,
                ConversationRoundMessage.message_id == Message.id).where(
                ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output",
            )))
            assert await observer.scalar(select(ActionAuthorization.id).where(
                ActionAuthorization.context_key == f"round:{round_id}",
            )) is None
            if revoke:
                assert saved.status == "ERROR_RESOLVED" and not output
                assert [name for name, _ in calls] == ["file_info"]
            else:
                assert saved.status == "SUCCEEDED" and output == [answer], saved.last_error
                assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_tools"
                assert saved.execution_result["usage"]["requests"] == 3
                assert saved.execution_result["usage"]["tool_calls"] == 2
                # The tolerated duplicate is a live read revalidation, not a
                # second inference or an additional tool effect/receipt.
                assert calls == [("file_info", {"uri": uri}), ("file_info", {"uri": uri}), ("file_read", {"uri": uri})]
    finally:
        if worker is not None and not worker.done():
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)
        await runner.cleanup()


async def _exercise(inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
                    provider_code, scenario, *, chat_context=None):
    legacy_local = chat_context is not None
    kept_legacy = legacy_local and scenario in {"external_catalog", "old_checkpoint", "older_attempt", "fallback_after_approval"}
    openai_responses = provider_code == "openai-api"
    groq = provider_code == "groq"
    portable_models = {
        "fireworks": "accounts/fireworks/models/synthetic",
        "groq": "openai/gpt-oss-20b",
        "nvidia": "nvidia/synthetic-nim",
        "huggingface": "openai/gpt-oss-120b:groq",
        "mammouth": "mammouth-recommended",
    }
    portable = provider_code in portable_models
    gateway = provider_code == "test-private-chat"
    expected_effort = {"groq": "low", "nvidia": "low", "huggingface": "max", "mammouth": "high"}.get(provider_code)
    plain = scenario == "plain"
    chat = not portable and provider_code not in {"openrouter", "openai-api"}
    contextual_writer = llm_call_service._persist_running_call

    async def require_native(call, *args, **options):
        if call.purpose != LLMCallPurpose.CONVERSATION_PROCESS_ADMISSION:
            assert call.conversation_round_id is None, "Chat used the contextual provider reservation."
        return await contextual_writer(call, *args, **options)

    monkeypatch.setattr(llm_call_service, "_persist_running_call", require_native)

    def forbid_settlement_fallback(*_args, **_kwargs):
        pytest.fail("Chat used the contextual tool settlement.")

    monkeypatch.setattr(rust_tool_turn, "_settle_legacy", forbid_settlement_fallback)
    monkeypatch.setattr(service, "_admit_round_legacy", forbid_settlement_fallback)
    monkeypatch.setattr(service, "_claim_next_round_legacy", forbid_settlement_fallback)
    if scenario not in {"process_approved", "process_restart"}:
        monkeypatch.setattr(call_admission, "_check_conversation_access", forbid_settlement_fallback)
    monkeypatch.setattr(rust_tool_turn, "ConversationReplyFilter", forbid_settlement_fallback)
    monkeypatch.setattr(rust_tool_turn, "conversation_reply_text", forbid_settlement_fallback)
    restarting = scenario.startswith("restart_")
    invented = scenario == "invented_turn"
    process_mounted = scenario.startswith("process_")
    process_launch = process_mounted and scenario != "process_mounted"
    fallback_case = scenario.startswith("fallback_")
    private_backup = scenario == "fallback_private_pair"
    fallback_before_tools = scenario in {"fallback_first", "fallback_to_openai", "fallback_private_pair"}
    budget_only = scenario == "fallback_budget"
    interruption = scenario == "fallback_stream_interrupted"
    no_effect = budget_only or interruption
    if budget_only:
        monkeypatch.setattr(runtime_settings, "TASK_AGENT_MAX_REQUESTS", 2)
    approved = fallback_case or scenario in {"approved", "process_mounted", "process_approved", "process_restart"}
    tool_name = "process_start_conversation" if process_launch else "file_info" if portable else "memory_remember"
    call_id = "launch-one" if process_launch else "read-one" if portable else "remember-one"
    db = inference_db
    if chat_context is None:
        agent, owner, _ = await _scope(db)
        owner_id = owner.id
    else:
        agent = await db.get(Agent, chat_context["agent_id"])
        assert agent is not None
        owner_id = chat_context["user_id"]
    await grant_privileges(db, owner_id, "PERMISSION_DECIDE")
    await sync_integrated_service_connections(agent.id)
    document_uri = None
    title = "Synthetic portable report"
    if portable and not plain:
        document = await document_service.create_document(
            owner_agent_id=agent.id, title=title, content="<p>Synthetic report body.</p>", task_id=None,
        )
        document_uri = f"document://{document.id}"
    definition = None
    if process_launch:
        engine = NativeProcessEngine()
        monkeypatch.setitem(process_registry._engines, engine.code, engine)
        definition = await workflow(agent, [])
    prior_task_id = None
    if legacy_local and process_launch:
        prior_task = Task(agent_id=agent.id, label="Previously completed synthetic work",
                          objective="<p>Previously handled elsewhere.</p>", status=TaskStatus.SUCCESS)
        db.add(prior_task)
        await db.flush()
        prior_task_id = prior_task.id

    async def add_declared_external(session):
        outside = ServiceModel(
            code="synthetic-local-boundary", label="Synthetic external catalogue",
            mcp_config={"type": "http", "url": f"http://127.0.0.1:{unused_tcp_port}/synthetic-mcp"},
            conversation_tools={"external": ["unavailable_lookup"]},
        )
        session.add(outside)
        await session.flush()
        session.add(Connection(agent_id=agent_id, service_id=outside.id, active=True))

    agent_id = agent.id
    if scenario == "external_catalog":
        await add_declared_external(db)
    connections = dict((await db.execute(select(ServiceModel.code, Connection.id).join(
        Connection, Connection.service_id == ServiceModel.id,
    ).where(Connection.agent_id == agent.id))).all())
    await set_connection_function_state(
        connections["memory"], "memory_remember", "enabled" if restarting else "ask", commit=False,
    )
    if process_mounted:
        await set_connection_function_state(connections["process"], "process_start_conversation", "ask", commit=False)
    elif "process" in connections:
        await set_connection_function_state(connections["process"], "process_start_conversation", "disabled", commit=False)
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic provider", catalog_code=provider_code)
        db.add(provider)
    provider_path = "/openai/v1" if groq else "/v1"
    # Older Mammouth connections are saved without the API version suffix.
    configured_path = "/" if provider_code == "mammouth" else provider_path
    provider.base_url = f"http://127.0.0.1:{unused_tcp_port}{configured_path}"
    if provider_code == "example.native-provider":
        monkeypatch.setattr(provider_catalog, "_plugin_providers", {})
        provider_catalog.prepare_plugin_providers([provider_catalog.ProviderProfile(
            code=provider_code, display_name="Synthetic native provider", provider_type="openai_compatible",
            auth_type="api_key", base_url=provider.base_url, token_url=None, documentation_url="",
            icon="smart_toy", color="solaire-blue", native_chat_completions=True,
        )])()
    provider.api_key = get_encryption_service().encrypt("synthetic-key")
    provider.is_active = True
    model_name = portable_models.get(
        provider_code, "gpt-5.4" if openai_responses else "deepseek-chat" if chat else "deepseek/deepseek-chat",
    )
    llm = LLM(code=f"rust-tools-{uuid4()}", label="Synthetic text model", llm_name=model_name, provider=provider,
              cost_per_input_token=1, cost_per_output_token=2)
    db.add(llm)
    await db.flush()
    profile = LlmProfile(label="Rust native MCP", text_low_llm_id=llm.id, text_low_reasoning_effort=expected_effort)
    db.add(profile)
    await db.flush()
    agent.profile_id = profile.id
    agent.agent_driver = "internal" if legacy_local else RUST_HARNESS_CODE
    fallback_model = None
    fallback_profile_id = None
    backup_openai = scenario == "fallback_to_openai"
    if fallback_case:
        backup_code = ("test-private-backup" if private_backup else "openai-api" if backup_openai
                       else "openrouter" if chat or openai_responses else "deepseek")
        backup = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == backup_code))
        if backup is None:
            backup = LLMProvider(name="Synthetic backup provider", catalog_code=backup_code)
            db.add(backup)
        backup.base_url = provider.base_url
        backup.api_key = get_encryption_service().encrypt("synthetic-fallback-key")
        backup.is_active = True
        fallback_model = LLM(code=f"rust-backup-{uuid4()}", label="Synthetic fallback model",
            llm_name="gpt-5.4" if backup_openai else "deepseek/deepseek-chat" if chat or openai_responses else "deepseek-chat",
            provider=backup,
            cost_per_input_token=1, cost_per_output_token=2)
        db.add(fallback_model)
        await db.flush()
        fallback_profile = LlmProfile(label="Synthetic fallback profile", text_low_llm_id=fallback_model.id)
        db.add(fallback_profile)
        await db.flush()
        agent.fallback_profile_id = fallback_profile_id = fallback_profile.id
    llm_id = llm.id
    await db.commit()
    if chat_context is None:
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id
    else:
        room_id = chat_context["room_id"]

    monkeypatch.setattr(settings, "APP_ENV", "prod" if legacy_local or portable or gateway else "dev")
    signal = Signal("synthetic-rust-native-tools")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(scheduler, "_shutdown_requested", False)
    control_run = AsyncMock(wraps=harness.HarnessConversationController().run)
    monkeypatch.setattr(controller, "run", control_run)
    dispatch = AsyncMock(wraps=harness.dispatch_conversation) if legacy_local else AsyncMock(return_value=DispatchResult(
        prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"),
    ))
    analyze = (AsyncMock(wraps=harness.analyze_conversation_work) if legacy_local else
               AsyncMock(return_value=ConversationWorkAnalysis()))
    monkeypatch.setattr(harness, "dispatch_conversation", dispatch)
    monkeypatch.setattr(harness, "analyze_conversation_work", analyze)
    monkeypatch.setattr(harness, "build_internal_skill_capabilities", AsyncMock(return_value=[]))
    sdk = AsyncMock(side_effect=AssertionError("The admitted conversation must use the Rust tool loop."))
    monkeypatch.setattr(harness, "create_agent", sdk)
    compatibility = Mock(side_effect=RuntimeError("The historical Chat engine remains selected."))
    if legacy_local:
        async def open_legacy_tools(*args, **kwargs):
            return compatibility(*args, **kwargs)

        monkeypatch.setattr(harness, "build_conversation_toolset", open_legacy_tools)
        monkeypatch.setattr(harness, "sdk_conversation_toolset", compatibility)
    elif process_mounted:
        monkeypatch.setattr(harness, "build_conversation_toolset", sdk)
        monkeypatch.setattr(harness, "sdk_conversation_toolset", sdk)
    # Do not import legacy modules to install spies: this scenario also qualifies
    # an image without the SDK. Detect imports even when another test loaded them.
    sdk_imports: list[str] = []
    import_module = builtins.__import__
    legacy_adapters = {"legacy_inference", "legacy_protocol_decoder", "pydantic_ai_utils"}
    legacy_modules = {f"app.llm.{adapter}" for adapter in legacy_adapters}

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = (globals or {}).get("__package__") or ""
        if legacy_local and level and package == "app.harness" and name == "conversation_interrupt":
            return compatibility()
        if (name == "pydantic_ai" or name.startswith("pydantic_ai.")
                or name in legacy_modules
                or (name == "app.llm" and legacy_adapters.intersection(fromlist or ()))
                or (level and package == "app.llm" and
                    (name in legacy_adapters or legacy_adapters.intersection(fromlist or ())))):
            sdk_imports.append(name)
            raise ImportError("The Rust conversation must not import " + name)
        return import_module(name, globals, locals, fromlist, level)

    real_http = httpx.AsyncHTTPTransport.handle_async_request
    real_http2 = httpx2.AsyncHTTPTransport.handle_async_request
    gateway_posts: list[str] = []

    async def python_http(transport, request):
        if ((process_launch or gateway) and request.method == "POST" and request.url.host == "127.0.0.1"
                and request.url.port == unused_tcp_port and not request.url.path.endswith("/embeddings")):
            if gateway:
                gateway_posts.append(request.url.path)
            if isinstance(transport, httpx2.AsyncHTTPTransport):
                return await real_http2(transport, request)
            return await real_http(transport, request)
        if request.method == "POST" and request.url.path.endswith("/embeddings"):
            query = json.loads(request.content)
            vector = [1.0] + [0.0] * (query.get("dimensions", 1536) - 1)
            return httpx.Response(200, json={"data": [{"embedding": vector} for _ in query["input"]]})
        assert request.method == "GET"
        return httpx.Response(200, json={"data": []})

    monkeypatch.setattr(httpx.AsyncHTTPTransport, "handle_async_request", python_http)
    monkeypatch.setattr(httpx2.AsyncHTTPTransport, "handle_async_request", python_http)
    receipt_boundary = asyncio.Event()
    saved_read_ids = []
    checked_read_ids = []
    bound_local: set[UUID] = set()
    pause_at_receipt = restarting or scenario == "process_restart"
    if pause_at_receipt or legacy_local:
        save = RoundCheckpointWriter.save

        async def hold_at_receipt(self, checkpoint):
            receipts = [item for item in checkpoint.data.get("effects", []) if item["status"] == "completed"]
            recording_receipt = bool(receipts)
            if scenario == "restart_without_receipt" and recording_receipt:
                receipt_boundary.set()
                await asyncio.Future()
            await save(self, checkpoint)
            if legacy_local and "rust_tool_turn" in checkpoint.data and self.round_id not in bound_local:
                journal = checkpoint.data["rust_tool_turn"]
                assert journal["production_local"] is True and not journal["external_reads"]
                async with get_db_session() as observer:
                    row = await observer.get(ConversationRound, self.round_id)
                    assert row is not None and row.encrypted_checkpoint and row.driver_code == "internal"
                    payload = await asyncio.to_thread(read_checkpoint_payload, row.encrypted_checkpoint)
                    assert payload["driver_code"] == "internal" and payload["runtime_run_id"] == str(self.round_id)
                    assert payload["data"]["rust_tool_turn"]["production_local"] is True
                    bound_local.add(self.round_id)
            if pause_at_receipt and recording_receipt and not receipt_boundary.is_set():
                if portable:
                    saved_read_ids.extend(item["operation_id"] for item in receipts)
                receipt_boundary.set()
                await asyncio.Future()

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_at_receipt)
    if portable and not plain:
        verify_read = rust_tool_turn._verify_saved_read

        async def observe_revalidation(catalog, receipt, **options):
            checked_read_ids.append(str(receipt.operation_id))
            await verify_read(catalog, receipt, **options)

        monkeypatch.setattr(rust_tool_turn, "_verify_saved_read", observe_revalidation)

    requests = []
    physical = []
    receipts = []
    tool_calls = []
    mounted_locally: set[str] = set()
    if legacy_local:
        original_catalog = ExecutionEvidenceClient.conversation_catalog

        async def observe_catalog(self, **options):
            result = await original_catalog(self, **options)
            if result is not None:
                server = self._mounted_server
                assert isinstance(server, MountedAgentMcp)
                mounted_locally.update(await server.native_effect_policies())
            return result

        monkeypatch.setattr(ExecutionEvidenceClient, "conversation_catalog", observe_catalog)
    answer = "D’accord, la demande a été traitée."
    answer_progress = asyncio.Event()
    runtime_events = []
    predicate = "preferred_report_format"
    arguments = json.dumps({"fact": {"predicate": predicate, "value": "pdf"},
                            "title": "Format de rapport synthétique"})
    if portable:
        arguments = json.dumps({"uri": document_uri})
    if definition is not None:
        arguments = json.dumps({"workflow_id": definition.code})
    admission_calls = []
    call_tool = ExecutionEvidenceClient.call_tool
    openai_reasoning = {"type": "reasoning", "id": "opaque-openai-state", "summary": [],
                        "encrypted_content": "synthetic-encrypted-state"}
    portable_summary = "Look up only the referenced document's metadata."

    async def observe_tool(self, name, args=None, **options):
        tool_calls.append(name)
        return await call_tool(self, name, args, **options)

    monkeypatch.setattr(ExecutionEvidenceClient, "call_tool", observe_tool)

    async def publish(runtime_room_id, event):
        assert runtime_room_id == room_id
        runtime_events.append(event)
        if event.message is not None and event.message.type == "text" and answer in event.message.content:
            answer_progress.set()

    monkeypatch.setattr(facade, "publish_runtime_event", publish)

    async def respond(request):
        body = await request.json()
        provider_chat = request.path.endswith("/chat/completions")
        auth = request.headers.get("Authorization")
        routed_openai = backup_openai if auth == "Bearer synthetic-fallback-key" else openai_responses
        assert body["stream"] is True
        if fallback_case:
            assert auth in {"Bearer synthetic-key", "Bearer synthetic-fallback-key"}
            physical.append(auth)
            if interruption:
                terminal = {"id": "abort", "object": "response", "model": body["model"], "created_at": 1,
                    "status": "failed", "usage": None, "error": {"message": "Synthetic interruption", "code": "overloaded_error"},
                    "output": [{"type": "message", "id": "partial", "role": "assistant", "status": "in_progress",
                                "content": [{"type": "output_text", "annotations": [], "text": "Only the primary spoke."}]}]}
                wire = responses_sse(terminal).replace('"type": "response.completed"', '"type": "response.failed"')
                return web.Response(text=wire, content_type="text/event-stream")
            should_fail = len(requests) == (0 if fallback_before_tools or budget_only else 1)
            if should_fail and auth == "Bearer synthetic-key":
                return web.json_response({"error": {"message": "Synthetic provider unavailable"}}, status=503)
        else:
            assert auth == "Bearer synthetic-key"
        instructions = (body["messages"][0]["content"] if provider_chat
                        else body.get("instructions") or body["input"][0]["content"])
        if definition is not None and "Prepare a bounded launch permission" in instructions:
            admission_calls.append(body)
            [tool] = body["tools"]
            name = tool["function"]["name"] if provider_chat else tool["name"]
            payload = json.dumps({"launches": [{"workflow_id": definition.code, "input": {}}]})
            if provider_chat:
                wire = chat_completions_sse(body["model"], tool=(name, "launch-permission", payload))
            else:
                wire = responses_sse({"id": "resp-admission", "object": "response", "model": body["model"],
                    "created_at": 1, "status": "completed", "usage": {"input_tokens": 9, "output_tokens": 2},
                    "output": [{"type": "function_call", "id": "plan-item", "status": "completed", "name": name,
                                "call_id": "launch-permission", "arguments": payload}]})
            return web.Response(text=wire, content_type="text/event-stream")
        assert provider_chat == chat, "The conversation changed its admitted protocol."
        index = len(requests)
        requests.append(body)
        if legacy_local and not index:
            offered = {tool["name"] for tool in body["tools"]}
            assert offered - SKILL_TOOLS == mounted_locally
            assert LOAD_SKILL in offered and len(mounted_locally) > 1
        if routed_openai:
            assert body["store"] is False and "previous_response_id" not in body
            assert body["include"] == ["reasoning.encrypted_content"]
            assert all(tool["strict"] is False for tool in body["tools"])
        elif openai_responses:
            assert "include" not in body and "synthetic-encrypted-state" not in json.dumps(body)
        if portable:
            assert request.headers["Accept"] == "text/event-stream"
            assert request.path == f"{provider_path}/responses" and body["model"] == model_name
            assert "previous_response_id" not in body and "include" not in body
            if provider_code in {"fireworks", "mammouth"}:
                assert body["store"] is False
            else:
                assert "store" not in body
            if expected_effort:
                assert body["reasoning"] == {"effort": expected_effort}
        if process_mounted and not (index and process_launch and approved):
            assert "No successful Process launch receipt has been observed in this run." in instructions
        if budget_only:
            assert auth == "Bearer synthetic-fallback-key" and index == 0 and not body.get("tools")
            return web.Response(text=chat_completions_sse(body["model"], text=answer), content_type="text/event-stream")
        final_item = {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                      "content": [{"type": "output_text", "annotations": [], "text": answer}]}
        if plain:
            assert index == 0
            item = final_item
        elif index == 0:
            offered = {tool["function"]["name"] if chat else tool["name"] for tool in body["tools"]}
            assert ("file_info" if portable else "memory_remember") in offered
            assert ("process_start_conversation" in offered) is process_mounted
            item = {"type": "function_call", "status": "completed", "id": "tool-item",
                    "name": tool_name, "arguments": arguments, "call_id": call_id}
        else:
            items = body["messages" if chat else "input"]
            if chat:
                if invented:
                    assert not any("Demande inventée" in str(message.get("content")) for message in items)
                [receipt] = [item for item in items if item.get("role") == "tool"]
                assert receipt["tool_call_id"] == call_id
                payload = json.loads(receipt["content"])
            else:
                if invented:
                    assert "Demande inventée" not in json.dumps(items, ensure_ascii=False)
                [receipt] = [item for item in items if isinstance(item, dict) and item.get("type") == "function_call_output"]
                assert receipt["call_id"] == call_id
                payload = json.loads(receipt["output"])
                if routed_openai:
                    state, proposal, result = items[-3:]
                    assert state == openai_reasoning
                    assert proposal["type"] == "function_call" and proposal["call_id"] == result["call_id"] == call_id
                    assert "synthetic-stored-only" not in json.dumps(items)
                if portable:
                    [proposal] = [entry for entry in items if entry.get("type") == "function_call"]
                    assert proposal == {"type": "function_call", "name": tool_name, "arguments": arguments,
                                        "call_id": receipt["call_id"]}
                    assert any(entry.get("role") == "assistant" and portable_summary in entry["content"] for entry in items)
                    assert not any(state in json.dumps(items) for state in ("synthetic-portable-state", "tool-item"))
            receipts.append(payload)
            if scenario == "fallback_after_approval":
                assert auth == "Bearer synthetic-fallback-key"
                assert not any(isinstance(item, dict) and "reasoning_content" in item for item in items)
            if process_launch and approved:
                assert isinstance(payload, dict) and "run_id" in payload, payload
                assert f"Successful Process launch receipts observed in this run: {payload['run_id']}." in instructions
            item = final_item
        if chat:
            wire = chat_completions_sse(
                body["model"], text=answer, tool=(tool_name, call_id, arguments) if index == 0 and not plain else None,
            )
            if invented and index == 0:
                # The tool must be refused even though the provider returned a
                # structurally valid call after this invented user turn.
                delta = {"content": "Première réponse.\n[Synthetic | human] Demande inventée.\n"}
                chunk = {"id": "synthetic-chat", "object": "chat.completion.chunk", "created": 1, "model": body["model"],
                         "choices": [{"index": 0, "delta": delta, "finish_reason": None}]}
                wire = f"data: {json.dumps(chunk)}\n\n{wire}"
        else:
            output = [item]
            if routed_openai and index == 0:
                output[:0] = [{"type": "reasoning", "id": "synthetic-stored-only", "summary": []}, openai_reasoning]
            if portable and index == 0 and not plain:
                output.insert(0, {"type": "reasoning", "id": "synthetic-portable-state",
                                  "summary": [{"type": "summary_text", "text": portable_summary}]})
            if invented and index == 0:
                output.insert(0, {"type": "message", "id": "fabricated", "role": "assistant", "status": "completed",
                                  "content": [{"type": "output_text", "annotations": [],
                                               "text": "Première réponse.\n[Synthetic | human] Demande inventée.\n"}]})
            wire = responses_sse({
                "id": f"resp-{index}", "object": "response", "model": body["model"], "created_at": 1,
                "status": "completed", "output": output,
                "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
            })
        if index == 0:
            return web.Response(text=wire, content_type="text/event-stream")
        if chat:
            head = chat_completions_sse(body["model"], text=answer, terminal=False)
        else:
            head = next(prefix for prefix in wire.split("\n\n") if '"response.output_text.delta"' in prefix)
            head = wire[:wire.index(head) + len(head)] + "\n\n"
        stream = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await stream.prepare(request)
        await stream.write(head.encode())
        await answer_progress.wait()
        await stream.write(wire.removeprefix(head).encode())
        return stream

    async def start():
        async with get_db_session():
            claimed = await claim_next_round("rust-native-tools")
            assert claimed is not None and claimed.lease_token is not None
            if legacy_local:
                assert claimed.driver_code == "internal"
            return claimed.id, asyncio.create_task(scheduler._execute(claimed.id, claimed.lease_token))

    server = web.Application()
    server.router.add_post(f"{provider_path}/chat/completions", respond)
    server.router.add_post(f"{provider_path}/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    pending_reference = None
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        monkeypatch.setattr(builtins, "__import__", require_native_import)
        async with asyncio.timeout(25):
            prompt = ("Réponds au message synthétique." if plain else
                      f"Read metadata of {document_uri}." if portable else
                      "Launch the synthetic complete dossier." if process_launch else
                      "Retiens que je préfère les rapports au format PDF.")
            if chat_context is not None:
                response = await chat_context["client"].post(
                    f"/api/chat/rooms/{room_id}/messages", headers=chat_context["headers"],
                    json={"text": prompt, "client_message_id": str(uuid4())},
                )
                assert response.status_code == 201, response.text
            else:
                async with get_db_session():
                    assert await native_facade.publish_internal_message(
                        user_id=owner_id, room_id=room_id, client_message_id=uuid4(), text=prompt,
                        release_request_transaction=True,
                    ) is not None
            if scenario in {"old_checkpoint", "older_attempt"}:
                async with get_db_session():
                    earlier = await claim_next_round("old-local-chat-worker")
                    assert earlier is not None and earlier.lease_token is not None
                    prior_id, prior_lease = earlier.id, earlier.lease_token
                if scenario == "old_checkpoint":
                    await RoundCheckpointWriter(prior_id, prior_lease).save(AgentRunCheckpoint(
                        "internal", str(prior_id), "running",
                        data={"version": 5, "resume_safe": True, "message_history": [], "effects": []},
                    ))
                async with get_db_session():
                    await service.interrupt_round(prior_id, lease_token=prior_lease)
            round_id, work = await start()
            if kept_legacy:
                await work
                compatibility.assert_called_once()
                assert not requests and not tool_calls and not bound_local
                async with get_db_session() as observer:
                    row = await observer.get(ConversationRound, round_id)
                    assert row is not None and row.driver_code == "internal"
                    assert row.last_error == "The historical Chat engine remains selected."
                    if scenario == "old_checkpoint":
                        assert row.encrypted_checkpoint is not None
                        payload = await asyncio.to_thread(read_checkpoint_payload, row.encrypted_checkpoint)
                        assert payload["data"]["message_history"] == [] and "rust_tool_turn" not in payload["data"]
                    else:
                        assert row.encrypted_checkpoint is None
                return
            if restarting:
                reached = asyncio.create_task(receipt_boundary.wait())
                try:
                    await asyncio.wait({work, reached}, return_when=asyncio.FIRST_COMPLETED)
                    async with get_db_session() as observer:
                        round_ = await observer.get(ConversationRound, round_id)
                        assert receipt_boundary.is_set(), round_.last_error
                finally:
                    reached.cancel()
                    await asyncio.gather(reached, return_exceptions=True)
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                assert work.cancelled()
                if scenario == "restart_catalog_drift":
                    async with get_db_session() as observer:
                        await add_declared_external(observer)
                if scenario == "restart_new_pending":
                    async with get_db_session() as observer:
                        [message] = list(await observer.scalars(select(Message).where(
                            Message.messenger_room_id == room_id, Message.direction == "inbound",
                        )))
                        pending_reference = uuid4().hex[:12]
                        observer.add(Interaction(
                            reference=pending_reference, kind="synthetic_review", agent_id=agent_id,
                            connection_id=message.connection_id, service_id=message.service_id, room_id=str(room_id),
                            title="Separate synthetic pending question", free_text=True,
                        ))
            elif invented or no_effect or plain:
                await work
            else:
                await work
                async with get_db_session() as observer:
                    saved = await observer.get(ConversationRound, round_id)
                    assert saved is not None
                    assert saved.status == "WAITING_APPROVAL", saved.last_error
                    [approval] = list(await observer.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"round:{round_id}",
                    )))
                    approval_id = approval.id
                    assert saved.execution_result["authorization_requests"] == [str(approval_id)]
                    assert approval.status == "pending" and approval.capability_name == tool_name
                    assert await read_committed_conversation_authorization(agent_id, f"round:{round_id}", approval_id) == "pending"
                    assert await read_committed_conversation_authorization(agent_id, f"round:{uuid4()}", approval_id) == "invalidated"
                    assert await observer.scalar(select(MemoryItem.id).where(
                        MemoryItem.owner_agent_id == agent_id,
                        MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == predicate,
                    )) is None
                    assert await observer.scalar(select(ConversationProcessLink.id).where(
                        ConversationProcessLink.round_id == round_id,
                    )) is None
                    if definition is not None:
                        assert await observer.scalar(select(ProcessRun.id).where(
                            ProcessRun.process_id == definition.id,
                        )) is None
                await deliver_authorization_notifications()
                async with get_db_session():
                    assert await answer_action(approval_id, user_id=owner_id, approved=approved)
                assert await wake_authorization_context(agent_id, f"round:{round_id}")
            if not invented and not no_effect and not plain:
                assert len(requests) == 1
                if scenario == "restart_without_receipt":
                    async with get_db_session():
                        assert await claim_next_round("rust-native-tools") is None
                else:
                    resumed_id, work = await start()
                    assert resumed_id == round_id
                    if scenario == "process_restart":
                        await receipt_boundary.wait()
                        work.cancel()
                        await asyncio.gather(work, return_exceptions=True)
                        assert work.cancelled() and len(requests) == 1
                        resumed_id, work = await start()
                        assert resumed_id == round_id
                    await work
        assert not sdk_imports, f"Chat attempted to import the Pydantic AI SDK: {sdk_imports}"
        if legacy_local:
            compatibility.assert_not_called()
            assert bound_local == {round_id}
        if pending_reference is not None:
            assert control_run.await_count == 2
            original, resumed = (call.args[0] for call in control_run.await_args_list)
            assert not original.pending_interactions
            assert any(item["reference"] == pending_reference for item in resumed.pending_interactions)
        if gateway:
            assert gateway_posts == ["/v1/chat/completions"] * (
                3 if private_backup else 1 if plain or fallback_case else 2
            )
        async with get_db_session() as observer:
            saved = await observer.get(ConversationRound, round_id)
            assert saved is not None
            if legacy_local:
                configured = await observer.get(Agent, agent_id)
                assert configured is not None and configured.agent_driver == saved.driver_code == "internal"
            memories = list(await observer.scalars(select(MemoryItem).where(
                MemoryItem.owner_agent_id == agent_id,
                MemoryItem.metadata_["atomic_fact"]["predicate"].as_string() == predicate,
            )))
            assert len(memories) == int(not portable and not no_effect and not process_launch
                                        and scenario not in {"denied", "invented_turn", "plain"}), receipts
            assert all(item.metadata_["atomic_fact"]["value"] == "pdf" for item in memories)
            calls = list(await observer.scalars(select(LLMCall).where(
                LLMCall.llm_id.in_([llm_id] if fallback_model is None else [llm_id, fallback_model.id]),
                LLMCall.conversation_round_id == round_id,
                LLMCall.purpose != LLMCallPurpose.CONVERSATION_PROCESS_ADMISSION,
            ).order_by(LLMCall.started_at)))
            assert sum(call.status == "error" for call in calls) == int(fallback_case)
            assert all(call.status in {"error", "completed"} for call in calls)
            assert all(call.task_id is None and call.agent_run_id == round_id for call in calls)
            output = list(await observer.scalars(select(Message.text).join(
                ConversationRoundMessage, ConversationRoundMessage.message_id == Message.id,
            ).where(ConversationRoundMessage.round_id == round_id, ConversationRoundMessage.role == "output")))
            if plain:
                assert saved.status == "SUCCEEDED" and output == [answer] and not receipts, saved.last_error
                assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_tools"
                assert len(calls) == len(requests) == 1 and calls[0].status == "completed"
                assert saved.execution_result["metadata"]["llm_call_ids"] == [str(calls[0].id)]
                assert saved.execution_result["usage"]["requests"] == 1
                assert saved.execution_result["usage"]["tool_calls"] == 0
            elif interruption:
                assert saved.status != "SUCCEEDED" and len(calls) == 1 and not output and not receipts
                assert physical == ["Bearer synthetic-key"]
            elif budget_only:
                assert saved.status == "SUCCEEDED" and output == [answer] and not receipts, saved.last_error
                assert len(calls) == 2 and physical == ["Bearer synthetic-key", "Bearer synthetic-fallback-key"]
                assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_tools"
            elif scenario in {"restart_without_receipt", "restart_catalog_drift"}:
                assert saved.status == "ERROR_RESOLVED", saved.last_error
                assert len(calls) == len(requests) == 1 and not receipts and not output
                if scenario == "restart_catalog_drift":
                    assert "no longer has its admitted scope or catalogue" in (saved.last_error or "")
            else:
                assert saved.status == "SUCCEEDED", saved.last_error
                assert saved.execution_result["metadata"]["inference_backend"] == "rust_conversation_tools"
                assert len(calls) == 2 + int(fallback_case) and len(requests) == 2 and output == [answer]
                if fallback_model is not None:
                    successful = [call for call in calls if call.status == "completed"]
                    backup_calls = successful if fallback_before_tools else successful[1:]
                    assert all(call.llm_id == fallback_model.id and call.fallback_from_llm_id == llm_id
                               and call.fallback_profile_id == fallback_profile_id and "503" in call.fallback_reason
                               for call in backup_calls)
                    assert len(physical) == 3 and physical.count("Bearer synthetic-fallback-key") == len(backup_calls)
                last_attempt = [event for event in runtime_events if event.attempt == saved.attempt_count]
                assert last_attempt[-1].kind == "finished" and last_attempt[-1].success
                assert sum(event.kind == "finished" for event in last_attempt) == 1
                [receipt] = receipts
                if portable:
                    assert title in json.dumps(receipt) and len({call.id for call in calls}) == 2
                    assert saved.execution_result["metadata"]["llm_call_ids"] == [str(call.id) for call in calls]
                    assert saved.execution_result["usage"]["requests"] == 2
                    assert saved.execution_result["usage"]["tool_calls"] == 1
                if scenario in {"denied", "process_denied"}:
                    assert receipt["authorization_status"] == "denied", receipt
                elif invented:
                    assert receipt["error"] == "The model invented another conversation turn."
                    assert await observer.scalar(select(ActionAuthorization.id).where(
                        ActionAuthorization.context_key == f"round:{round_id}",
                    )) is None
                elif not process_launch and not portable:
                    assert receipt.get("memory_id") == str(memories[0].id), receipt
                if process_launch:
                    assert definition is not None
                    launched = list(await observer.scalars(select(ProcessRun.id).where(ProcessRun.process_id == definition.id)))
                    linked = list(await observer.scalars(select(ConversationProcessLink.process_run_id).where(
                        ConversationProcessLink.round_id == round_id,
                    )))
                    assert len(launched) == int(approved) and linked == launched, receipt
                    if approved:
                        assert str(launched[0]) == receipt["run_id"]
            if prior_task_id is not None:
                assert list(await observer.scalars(select(Task.id).where(Task.agent_id == agent_id))) == [prior_task_id]
                historical = await observer.get(Task, prior_task_id)
                assert historical is not None and historical.status == TaskStatus.SUCCESS
                assert await observer.scalar(select(TaskAttempt.id).where(TaskAttempt.task_id == prior_task_id)) is None
        assert len(admission_calls) == int(process_launch and approved)
        if plain:
            assert not tool_calls
        elif portable:
            # Revalidation may inspect the resource again, but it does not
            # spend a new logical tool slot or replace the saved receipt.
            assert len(saved_read_ids) == 1 and checked_read_ids == saved_read_ids
            assert tool_calls == [tool_name, tool_name]
        else:
            assert tool_calls == [tool_name] * (0 if invented or no_effect else 2 if approved else 1)
        dispatch.assert_awaited_once()
        analyze.assert_awaited_once()
        sdk.assert_not_called()
    finally:
        if work is not None:
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
