"""Use the real MCP proxy from the Rust Chat, Deep and Task entry points."""

import asyncio
import builtins
import json
import os
import socket
import sys
from contextlib import AsyncExitStack, asynccontextmanager
from importlib.util import resolve_name
from pathlib import Path
from unittest.mock import AsyncMock
from uuid import uuid4

import httpx
import httpx2
import pytest
import uvicorn
from aiohttp import web
from fastmcp import FastMCP
from fastmcp.server.dependencies import get_context, get_http_request
from fastmcp.server.providers.proxy import ProxyProvider, ProxyTool
from mcp.types import ToolAnnotations
from sqlalchemy import select, update
from sse_starlette.sse import AppStatus
from starlette.requests import Request
from starlette.responses import JSONResponse

from app.agent import DispatchDecision, DispatchResult, executor_service, facade, registry
from app.agent.contracts import AgentRunContext, ConversationWorkAnalysis, ResolvedModel
from app.agent.models import Agent
from app.chat.tests.test_attachment_http import attachment_context as attachment_context
from app.chat.tests.test_native_facade import _scope
from app.connection import Connection
from app.connection.facade import set_connection_function_state
from app.conversation import controller, deep
from app.conversation import facade as chat_facade
from app.conversation import scheduler as chat_scheduler
from app.conversation.checkpoint_journal import RoundCheckpointWriter, read_checkpoint_payload
from app.conversation.models import ConversationRound, DeepSubmission
from app.conversation.service import claim_next_round
from app.conversation.tests.standalone_site import configure_empty_normal_chat
from app.harness import conversation, rust_driver, rust_tool_turn
from app.harness.mcp_toolset import ExecutionEvidenceClient
from app.llm import LlmProfile
from app.llm.models import LLMCall
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import Message, create_internal_room, inbound, native_facade
from app.messenger.events import Signal
from app.messenger.service import handle_incoming
from app.services import ServiceModel, authorization, mcp_loader, sync_integrated_service_connections
from app.services.authorization_models import ActionAuthorization
from app.services.contracts import EXECUTION_META_KEY, ToolCallRejectedError
from app.services.facade import answer_action, wake_authorization_context
from app.services.models import TaskMcpReceipt
from app.task import initialize_scope
from app.task import scheduler as task_scheduler
from app.task.models import Task, TaskStatus
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from core.util import get_encryption_service
from tests import conftest as inference_fixtures
from tests.authorization_fixtures import grant_privileges


chat_completions_sse = inference_fixtures.chat_completions_sse
responses_sse = inference_fixtures.responses_sse


@asynccontextmanager
async def remote_service(transport, *, stateless=False, legacy=False):
    remote = FastMCP("Synthetic inventory")
    calls = []
    session_headers = []

    @remote.tool(annotations=ToolAnnotations(readOnlyHint=True, destructiveHint=False))
    async def lookup(code: str) -> dict[str, str]:
        assert get_http_request().headers["authorization"] == "Bearer synthetic-mcp-key"
        request = get_context().request_context
        assert request is not None
        assert EXECUTION_META_KEY not in (request.meta or {})
        assert authorization.AUTHORIZATION_META_KEY not in (request.meta or {})
        calls.append(code)
        return {"code": code, "value": "Synthetic result"}

    @remote.tool
    async def mutate(code: str) -> str:
        raise AssertionError(f"An external mutation was dispatched for {code}.")

    @remote.tool(annotations=ToolAnnotations(readOnlyHint=True))
    async def unselected() -> str:
        raise AssertionError("An unselected tool was dispatched.")

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        sock.listen()
        port = sock.getsockname()[1]
        path = "/sse" if transport == "sse" else "/mcp"
        application = remote.http_app(transport=transport, path=path, stateless_http=stateless)

        async def observe_wire(scope, receive, send):
            if scope["type"] != "http" or scope["method"] != "POST":
                await application(scope, receive, send)
                return
            body = await Request(scope, receive).body()
            message = json.loads(body) if body else {}
            if legacy and message.get("method") == "server/discover":
                await JSONResponse({
                    "jsonrpc": "2.0", "id": message["id"],
                    "error": {"code": -32601, "message": "Method not found"},
                })(scope, receive, send)
                return
            if message.get("method") == "tools/call":
                session_headers.append(dict(scope["headers"]).get(b"mcp-session-id"))
            forwarded = False

            async def forward_body():
                nonlocal forwarded
                if not forwarded:
                    forwarded = True
                    return {"type": "http.request", "body": body, "more_body": False}
                return await receive()

            await application(scope, forward_body, send)

        server = uvicorn.Server(uvicorn.Config(observe_wire,
            log_level="error", lifespan="on", timeout_graceful_shutdown=1))
        work = asyncio.create_task(server.serve(sockets=[sock]))
        try:
            async with asyncio.timeout(10):
                while not server.started:
                    if work.done():
                        await work
                    await asyncio.sleep(0.01)
            yield f"http://127.0.0.1:{port}{path}", port, calls, session_headers
        finally:
            server.should_exit = True
            await asyncio.wait_for(work, 10)


@pytest.mark.asyncio
@pytest.mark.parametrize(("entry", "scenario", "transport"), [
    ("chat", "enabled", "http"), ("chat", "changed_before_dispatch", "http"),
    ("chat", "changed_at_dispatch", "http"), ("chat", "changed_during_probe", "http"),
    ("chat", "stateless", "http"), ("chat", "legacy_session", "http"),
    ("chat", "legacy_production", "http"),
    ("deep", "ask", "sse"), ("deep", "recover", "http"), ("deep", "changed_on_recovery", "http"),
    ("deep", "requires_new_approval", "http"),
    ("task", "enabled", "http"), ("task", "unplanned", "http"), ("task", "unplanned_rotated", "http"),
])
async def test_external_read_follows_the_rust_loop_and_its_live_connection(
    inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, entry, scenario, transport,
):
    monkeypatch.setattr(AppStatus, "should_exit", False)
    for key in tuple(os.environ):
        if key.lower() in {"http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"}:
            monkeypatch.delenv(key)
    assert runtime_binary(RuntimeFeature.MCP_HTTP_TRANSPORT) is not None
    stateless = scenario == "stateless"
    legacy = scenario.startswith("legacy_")
    if legacy and runtime_binary(RuntimeFeature.MCP_HTTP_SESSIONS) is None:
        pytest.skip("This image has no native MCP session invocation")
    async with remote_service(transport, stateless=stateless, legacy=legacy) as (url, port, remote_calls, session_headers):
        await _exercise(
            inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
            entry, scenario, transport, url, port, remote_calls,
        )
        if transport == "http":
            assert len(session_headers) == len(remote_calls)
            if legacy:
                assert session_headers and all(session_headers)
            if stateless:
                assert not any(session_headers)


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "enabled", "recover", "requires_new_approval", "changed_during_probe",
    "ask", "ask_denied", "ask_revoked", "ask_consumed", "unqualified",
])
async def test_chat_stdio_read_uses_the_live_lease_and_current_authority(
    attachment_context, inference_db, monkeypatch, tmp_path, unused_tcp_port, responses_sse, chat_completions_sse, scenario,
):
    assert runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT) is not None
    await _exercise(
        inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
        "chat", scenario, "stdio", None, None, [],
        stdio_trace=tmp_path / "chat-stdio-read", chat_context=attachment_context,
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("scenario", [
    "production_ask_resume", "production_ask_revoked", "production_ask_enabled_late",
    "production_ask_stdio_command_changed", "production_ask_transport_changed",
])
async def test_production_sonnet_chat_asks_once_for_its_bound_stdio_read(
    attachment_context, inference_db, monkeypatch, tmp_path, unused_tcp_port, responses_sse, chat_completions_sse, scenario,
):
    assert runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT) is not None
    async with AsyncExitStack() as local_services:
        alternative = None
        if scenario == "production_ask_transport_changed":
            alternative = await local_services.enter_async_context(remote_service("http"))
        await _exercise(
            inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
            "chat", scenario, "stdio", None, None, [],
            stdio_trace=tmp_path / "synthetic-stdio-only", chat_context=attachment_context,
            production_chat_provider="anthropic-api", replacement=alternative[:2] if alternative else None,
        )
        if alternative is not None:
            assert not alternative[2] and not alternative[3]


@pytest.mark.asyncio
@pytest.mark.parametrize(("chat_provider", "scenario", "transport"), [
    *(("openai-api", scenario, "http") for scenario in (
        "production_ask", "production_ask_denied", "production_ask_rotated", "production_ask_rebound",
        "production_ask_resume", "production_ask_remembered", "production_ask_enabled_late",
    )),
    *(("anthropic-api", scenario, "http") for scenario in (
        "production_ask_resume", "production_ask_revoked", "production_ask_enabled_late", "production_ask_rebound",
    )),
    *(("anthropic-api", scenario, "sse") for scenario in (
        "production_ask_resume", "production_ask_revoked", "production_ask_enabled_late", "production_ask_transport_changed",
        "production_ask_native_unavailable",
    )),
])
async def test_production_internal_chat_asks_once_for_its_bound_http_read(
    attachment_context, inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse, scenario, chat_provider,
    transport,
):
    monkeypatch.setattr(AppStatus, "should_exit", False)
    for key in tuple(os.environ):
        if key.lower() in {"http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"}:
            monkeypatch.delenv(key)
    async with AsyncExitStack() as local_services:
        url, port, remote_calls, session_headers = await local_services.enter_async_context(remote_service(transport))
        alternative = None
        if scenario == "production_ask_transport_changed":
            alternative = await local_services.enter_async_context(remote_service("http"))
        await _exercise(inference_db, monkeypatch, unused_tcp_port, responses_sse, chat_completions_sse,
                        "chat", scenario, transport, url, port, remote_calls, chat_context=attachment_context,
                        production_chat_provider=chat_provider, replacement=alternative[:2] if alternative else None)
        assert len(session_headers) == len(remote_calls)
        if alternative is not None:
            assert not alternative[2] and not alternative[3]


async def _exercise(db, monkeypatch, model_port, responses_sse, chat_completions_sse,
                    entry, scenario, transport, url, mcp_port, remote_calls, *, stdio_trace=None, chat_context=None,
                    production_chat_provider="openai-api", replacement=None):
    sonnet = production_chat_provider == "anthropic-api"
    chat_wire = entry != "chat" or sonnet
    unplanned = scenario.startswith("unplanned")
    stdio_ask = stdio_trace is not None and scenario.startswith("ask")
    production_ask = scenario.startswith("production_ask")
    late_enable = scenario == "production_ask_enabled_late"
    native_unavailable = scenario == "production_ask_native_unavailable"
    chat_ask = stdio_ask or (production_ask and not late_enable)
    denied = scenario in {"ask_denied", "production_ask_denied"}
    revoked = scenario in {"ask_revoked", "production_ask_revoked"}
    monkeypatch.setattr(rust_driver.settings, "APP_ENV",
                        "prod" if stdio_trace is not None or scenario == "legacy_production" or production_ask else "dev")
    monkeypatch.setitem(registry._DRIVER_SPECS, rust_driver.RUST_HARNESS.code, rust_driver.RUST_HARNESS)
    monkeypatch.setitem(authorization._context_guards, "deep", deep._authorization_scope)
    if chat_context is None:
        agent, owner, _ = await _scope(db)
        owner_id = owner.id
    else:
        agent = await db.get(Agent, chat_context["agent_id"])
        assert agent is not None
        owner_id = chat_context["user_id"]
    agent.agent_driver = "internal" if production_ask else rust_driver.RUST_HARNESS.code
    await grant_privileges(db, owner_id, "PERMISSION_DECIDE")
    if sonnet:
        await configure_empty_normal_chat(db, agent.id)
        await db.execute(update(LlmProfile).where(LlmProfile.is_default_fallback.is_(True)).values(is_default_fallback=False))
    else:
        await sync_integrated_service_connections(agent.id)
    process = await db.scalar(select(Connection).join(ServiceModel).where(
        Connection.agent_id == agent.id, ServiceModel.code == "process",
    ))
    if process is not None:
        await set_connection_function_state(process.id, "process_start_conversation", "disabled", commit=False)
    if stdio_trace is None:
        config = {"type": transport, "url": url, "headers": {"Authorization": "Bearer synthetic-mcp-key"}}
    else:
        fixture = Path(__file__).parents[2] / "services/tests/stdio_fixture.py"
        outcome = "unqualified" if scenario == "unqualified" else "enabled"
        config = {"type": "stdio", "command": sys.executable, "args": [str(fixture), str(stdio_trace), outcome],
                  "env": {"MCP_FIXTURE_VALUE": "synthetic configured"}}
    if production_ask and stdio_trace is not None:
        # Executable Services are created by local human administrators, not by the signed plugin catalogue.
        assert chat_context is not None
        service_client, headers = chat_context["client"], chat_context["headers"]
        created = await service_client.post("/api/services", headers=headers, json={
            "code": "synthetic-inventory", "label": "Synthetic inventory", "mcp_config": config,
        })
        assert created.status_code == 201, created.text
        created_id = created.json()["id"]
        enabled = await service_client.patch(f"/api/services/{created_id}/conversation-tools", headers=headers, json={
            "source": "external", "name": "lookup", "enabled": True,
        })
        assert enabled.status_code == 200 and enabled.json() == {"enabled": True}, enabled.text
        service = await db.get(ServiceModel, created_id)
        assert service is not None and service.catalog is None and service.capabilities == ["stdio.mcp"]
    else:
        installation = {"capabilities":[f"{transport}.mcp"], "catalog":{
            "version":"1.0.0", "plugin_code":"synthetic.inventory", "plugin_version":"1.0.0",
        }} if production_ask else {}
        service = ServiceModel(code="synthetic-inventory", label="Synthetic inventory", mcp_config=config, **installation,
                               conversation_tools={"external": ["lookup"] if entry == "chat" else ["lookup", "mutate"]})
        db.add(service)
        await db.flush()
    connection = Connection(agent_id=agent.id, service_id=service.id, active=True)
    db.add(connection)
    await db.flush()
    connection_id = connection.id
    mode = "ask" if scenario == "ask" or chat_ask or late_enable or scenario == "unqualified" else "enabled"
    await set_connection_function_state(connection_id, "lookup", mode, commit=False)
    if unplanned:
        await set_connection_function_state(connection_id, "unselected", "disabled", commit=False)
    provider_code = production_chat_provider if production_ask else "deepseek" if chat_wire else "openrouter"
    provider = await db.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
    if provider is None:
        provider = LLMProvider(name="Synthetic external read model provider", catalog_code=provider_code)
        db.add(provider)
    provider.base_url = f"http://127.0.0.1:{model_port}/v1"
    provider.api_key = get_encryption_service().encrypt("synthetic-model-key")
    provider.is_active = True
    model = LLM(provider=provider, code=f"external-read-{uuid4().hex}", label="Synthetic model",
                llm_name=("claude-sonnet-4-6" if sonnet else "gpt-4o-synthetic-inventory" if production_ask
                          else "deepseek-chat" if chat_wire else "deepseek/deepseek-chat"),
                cost_per_input_token=1, cost_per_output_token=2)
    db.add(model)
    await db.flush()
    db.add(profile := LlmProfile(label="Rust external read", text_low_llm_id=model.id, text_standard_llm_id=model.id,
                                 text_low_reasoning_effort="none" if sonnet else None))
    await db.flush()
    agent.profile_id = profile.id
    model_id, agent_id, service_id = model.id, agent.id, service.id
    model_code = model.code
    service_code = service.code
    uses_native_mcp = transport in {"http", "stdio"} or runtime_binary(RuntimeFeature.MCP_SSE_TRANSPORT) is not None
    if uses_native_mcp:
        assert runtime_binary(RuntimeFeature.MCP_TOOL_DISCOVERY) is not None
        sdk_tool_list = ProxyProvider._list_tools

        async def list_with_sdk(proxy):
            if (isinstance(proxy, mcp_loader._ResilientProxyProvider)
                    and proxy._discovery_source == service_code
                    and mcp_loader.dispatch_connection.get() is None):
                pytest.fail("The external MCP catalogue used SDK discovery")
            return await sdk_tool_list(proxy)

        monkeypatch.setattr(ProxyProvider, "_list_tools", list_with_sdk)
        assert runtime_binary(RuntimeFeature.MCP_TOOL_INVOCATION) is not None
        sdk_tool_call = ProxyTool.run

        async def call_with_sdk(proxy, arguments, context=None):
            if proxy.name == "lookup" and (stdio_trace is not None or mcp_loader.dispatch_connection.get() is not None):
                pytest.fail("The authorized read used the SDK tools/call")
            return await sdk_tool_call(proxy, arguments, context)

        monkeypatch.setattr(ProxyTool, "run", call_with_sdk)
        if native_unavailable:
            async def fail_before_native_dispatch(*args, **kwargs):
                # The native pipe returned "unsupported" before dispatch.
                # A fallback would be caught by the real proxy sentinel above.
                return None

            monkeypatch.setattr(mcp_loader.NativeProxyTool, "_invoke_native", fail_before_native_dispatch)
    # Service codes are published exactly. MCP's own namespace uses an underscore separator.
    read_tool, write_tool = f"{service_code}_lookup", f"{service_code}_mutate"
    item_code = "SYN-42" if stdio_trace is not None else "TEST-42"
    expected_content = "Synthetic label" if stdio_trace is not None else {"code": item_code, "value": "Synthetic result"}
    compatibility = scenario == "unqualified"
    prompt = f"Read the external inventory code {item_code}."

    def attempted_reads():
        if stdio_trace is not None:
            return ([item_code for line in stdio_trace.read_text().splitlines() if line == "lookup"]
                    if stdio_trace.exists() else [])
        return remote_calls

    room_id = task_id = None
    if entry == "task":
        task = Task(label="Synthetic inventory lookup", objective=f"<p>{prompt}</p>", status=TaskStatus.DISPATCH,
                    forced_route="EXEC", forced_effort="standard", agent=agent, requester_user_id=owner_id,
                    data={} if unplanned else {"plan_tools": [read_tool, write_tool]})
        db.add(task)
        if unplanned:
            await initialize_scope(task)
        await db.flush()
        task_id = task.id
    await db.commit()
    if chat_context is not None:
        room_id = chat_context["room_id"]
    elif entry != "task":
        room = await create_internal_room(actor_user_id=owner_id, agent_id=agent_id)
        assert room is not None
        room_id = room.id

    signal = Signal("synthetic-external-rust")
    signal.connect(handle_incoming)
    monkeypatch.setattr(inbound, "message_received", signal)
    monkeypatch.setattr(chat_scheduler, "_shutdown_requested", False)
    monkeypatch.setattr(controller, "run", conversation.HarnessConversationController().run)
    progress = AsyncMock(wraps=chat_facade.publish_runtime_event)
    if stdio_ask:
        monkeypatch.setattr(chat_facade, "publish_runtime_event", progress)
    monkeypatch.setattr(conversation, "dispatch_conversation", AsyncMock(return_value=DispatchResult(
        prompt="Synthetic routing", decision=DispatchDecision(route="EXEC"),
    )))
    monkeypatch.setattr(conversation, "analyze_conversation_work", AsyncMock(return_value=ConversationWorkAnalysis()))
    monkeypatch.setattr(facade, "_build_task_run_context", AsyncMock(return_value=AgentRunContext()))
    monkeypatch.setattr(executor_service, "executor_instructions", AsyncMock(return_value=""))
    monkeypatch.setattr(facade, "resolve_execution_model", AsyncMock(return_value=ResolvedModel(
        id=model_id, code=model.code, model_name=model.llm_name, label=model.label, requested_effort="standard",
    )))
    sdk = AsyncMock(side_effect=AssertionError("The external read must be orchestrated by Rust."))
    monkeypatch.setattr(conversation, "create_agent", sdk)
    monkeypatch.setattr(rust_driver, "run_rust_task_text", sdk)

    legacy_attempts: list[str] = []
    import_module = builtins.__import__

    def require_native_import(name, globals=None, locals=None, fromlist=(), level=0):
        package = (globals or {}).get("__package__")
        module = resolve_name("." * level + name, package) if level and package else name
        for candidate in (module, *(f"{module}.{attribute}" for attribute in (fromlist or ()))):
            if (candidate in {"app.llm.legacy_protocol_decoder", "app.harness.conversation_interrupt"}
                    or candidate.split(".", 1)[0] == "pydantic_ai"):
                legacy_attempts.append(candidate)
                raise ImportError(f"The native external read must not import {candidate}.")
        return import_module(name, globals, locals, fromlist, level)

    monkeypatch.setattr(builtins, "__import__", require_native_import)

    def intercept(send):
        async def route(transport, request):
            if request.url.port == mcp_port or (replacement is not None and request.url.port == replacement[1]):
                if request.method == "POST":
                    payload = json.loads(await request.aread())
                    assert payload.get("method") != "tools/call", "MCP read used the Python HTTP transport"
                return await send(transport, request)
            if request.method == "POST" and request.url.path.endswith("/embeddings"):
                query = json.loads(request.content)
                vector = [1.0] + [0.0] * (query.get("dimensions", 1536) - 1)
                return httpx.Response(200, json={"data": [{"embedding": vector} for _ in query["input"]]})
            assert request.method == "GET"
            return httpx.Response(200, json={"data": []})
        return route

    for lib in (httpx, httpx2):
        transport = lib.AsyncHTTPTransport
        monkeypatch.setattr(transport, "handle_async_request", intercept(transport.handle_async_request))

    requests = []
    verified_owner_receipts = []
    sealed_before_resume = None
    boundary = asyncio.Event()
    if sonnet:
        read_committed = ExecutionEvidenceClient.production_chat_ask_receipt

        async def verify_owner_receipt(self, name, arguments, schema, binding, round_id, operation, request):
            receipt = await read_committed(self, name, arguments, schema, binding, round_id, operation, request)
            if receipt is not None:
                verified_owner_receipts.append((request, round_id, name))
            return receipt

        monkeypatch.setattr(ExecutionEvidenceClient, "production_chat_ask_receipt", verify_owner_receipt)
    blocked_recovery = scenario in {"changed_on_recovery", "requires_new_approval"}
    drift = scenario in {"production_ask_rotated", "production_ask_rebound", "production_ask_transport_changed",
                         "production_ask_stdio_command_changed"}
    replacement_trace = (stdio_trace.with_name("synthetic-stdio-rebound")
                         if stdio_trace is not None and scenario == "production_ask_stdio_command_changed" else None)
    blocked_approval = revoked or scenario == "ask_consumed" or drift
    recovery = scenario == "recover" or blocked_recovery
    if recovery:
        relay = rust_tool_turn.relay_native_turn

        async def hold(process, request, *, inference_id, replay, **options):
            if not replay and len(requests) == 1 and not boundary.is_set():
                boundary.set()
                await asyncio.Future()
            return await relay(process, request, inference_id=inference_id, replay=replay, **options)

        monkeypatch.setattr(rust_tool_turn, "relay_native_turn", hold)
    if scenario in {"ask_consumed", "production_ask_resume"}:
        save = RoundCheckpointWriter.save

        async def hold_after_read(self, checkpoint):
            await save(self, checkpoint)
            if not boundary.is_set() and any(
                effect.get("tool_name") == read_tool and effect.get("status") == "completed"
                for effect in checkpoint.data.get("effects", [])
            ):
                boundary.set()
                await asyncio.Future()

        monkeypatch.setattr(RoundCheckpointWriter, "save", hold_after_read)

    async def rotate_connection():
        async with get_db_session() as db:
            live = await db.get(ServiceModel, service_id)
            live.mcp_config = {**config, "headers": {"Authorization": "Bearer rotated-synthetic-mcp-key"}}

    changed = (scenario in {"changed_before_dispatch", "changed_at_dispatch", "changed_during_probe", "unplanned_rotated"}
               or late_enable or native_unavailable)
    if scenario in {"changed_at_dispatch", "changed_during_probe"}:
        authorize = mcp_loader.MountedAgentMcp.authorize_external_read
        checks = 0

        async def change_after_authorization(server):
            nonlocal checks
            await authorize(server)
            checks += 1
            if checks == (1 if scenario == "changed_at_dispatch" else 2):
                if stdio_trace is None:
                    await rotate_connection()
                else:
                    # The child has been authorized to initialize, but must
                    # check the live enabled policy again before tools/call.
                    async with get_db_session():
                        await set_connection_function_state(connection_id, "lookup", "ask")

        monkeypatch.setattr(mcp_loader.MountedAgentMcp, "authorize_external_read", change_after_authorization)

    answer = ("External inventory access was denied." if (changed and stdio_trace is not None) or denied
              else "External inventory checked.")

    async def respond(request):
        body = await request.json()
        assert request.headers.get("Authorization") == "Bearer synthetic-model-key" and body["stream"] is True
        index = len(requests)
        requests.append(body)
        offered = {item["function"]["name"] if chat_wire else item["name"] for item in body.get("tools", [])}
        assert read_tool in offered and write_tool not in offered
        if sonnet:
            assert offered == {read_tool} and body["model"] == "claude-sonnet-4-6"
        assert f"{service_code}_unselected" not in offered and "synthetic-mcp-key" not in json.dumps(body)
        args = json.dumps({"code": item_code})
        if not index:
            if scenario in {"changed_before_dispatch", "unplanned_rotated"}:
                await rotate_connection()
            if late_enable:
                async with get_db_session():
                    await set_connection_function_state(connection_id, "lookup", "enabled")
            item = {"type": "function_call", "status": "completed", "id": "tool-item", "call_id": "read-1",
                    "name": read_tool, "arguments": args}
            text = ""
        else:
            assert index == 1
            if chat_wire:
                [receipt] = [item for item in body["messages"] if item.get("role") == "tool"]
                assert receipt["tool_call_id"] == "read-1"
                content = receipt["content"]
            else:
                [receipt] = [item for item in body["input"] if item.get("type") == "function_call_output"]
                assert receipt["call_id"] == "read-1"
                content = receipt["output"]
            if denied:
                assert json.loads(content) == {"status": "error", "authorization_status": "denied"}
                assert not attempted_reads()
            elif changed:
                assert ("Synthetic result" if stdio_trace is None else "Synthetic label") not in content
                assert not attempted_reads()
            else:
                assert json.loads(content) == expected_content
            item = {"type": "message", "id": "answer", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "annotations": [], "text": answer}]}
            text = answer
        wire = chat_completions_sse(body["model"], text=text, tool=(read_tool, "read-1", args) if not index else None
                                   ) if chat_wire else responses_sse({
            "id": f"external-{index}", "object": "response", "model": body["model"], "created_at": 1,
            "status": "completed", "output": [item],
            "usage": {"input_tokens": 12, "output_tokens": 3, "total_tokens": 15},
        })
        return web.Response(text=wire, content_type="text/event-stream")

    server = web.Application()
    server.router.add_post("/v1/chat/completions" if chat_wire else "/v1/responses", respond)
    runner = web.AppRunner(server, handler_cancellation=True)
    await runner.setup()
    work = None
    approval_id = None

    async def start_chat(worker, *, expected_round=None, previous_lease=None):
        async with get_db_session():
            row = await claim_next_round(worker)
            assert row is not None and row.lease_token is not None and row.lease_token != previous_lease
            assert expected_round is None or row.id == expected_round
            round_id, lease = row.id, row.lease_token
        return round_id, lease, asyncio.create_task(chat_scheduler._execute(round_id, lease))

    async def interrupt_chat_after_read(work):
        paused = asyncio.create_task(boundary.wait())
        try:
            done, _ = await asyncio.wait({paused, work}, return_when=asyncio.FIRST_COMPLETED)
            assert paused in done
            assert len(requests) == 1 and attempted_reads() == [item_code]
        finally:
            paused.cancel()
            work.cancel()
            await asyncio.gather(paused, work, return_exceptions=True)

    try:
        await web.TCPSite(runner, "127.0.0.1", model_port).start()
        async with asyncio.timeout(35):
            if entry == "task":
                claim = await task_scheduler._claim_specific(task_id, priority=0)
                assert claim is not None
                await task_scheduler._run_claimed_action(claim[0], claim[1], claim[-1])
                lineage = LLMCall.task_id == task_id
            else:
                if chat_context is not None:
                    response = await chat_context["client"].post(
                        f"/api/chat/rooms/{room_id}/messages", headers=chat_context["headers"],
                        json={"client_message_id": str(uuid4()), "text": prompt},
                    )
                    assert response.status_code == 201, response.text
                else:
                    async with get_db_session():
                        assert await native_facade.publish_internal_message(
                            user_id=owner_id, room_id=room_id, client_message_id=uuid4(), release_request_transaction=True,
                            text=f"@deep {prompt}" if entry == "deep" else prompt,
                        ) is not None
                if entry == "chat":
                    round_id, lease, work = await start_chat("rust-external-read")
                    if recovery:
                        await interrupt_chat_after_read(work)
                        if scenario == "requires_new_approval":
                            async with get_db_session():
                                await set_connection_function_state(connection_id, "lookup", "ask")
                        _, lease, work = await start_chat("rust-external-read-recovery", expected_round=round_id, previous_lease=lease)
                    await work
                    if chat_ask:
                        context_key = f"round:{round_id}"
                        async with get_db_session() as observer:
                            waiting = await observer.get(ConversationRound, round_id)
                            assert waiting is not None
                            assert waiting.status == "WAITING_APPROVAL", (waiting.last_error, legacy_attempts)
                            assert waiting.lease_token is None and len(requests) == 1 and not attempted_reads()
                            [approval] = list(await observer.scalars(select(ActionAuthorization).where(
                                ActionAuthorization.context_key == context_key,
                            )))
                            assert approval.status == "pending" and approval.capability_name == "lookup"
                            assert approval.agent_id == agent_id and approval.service_id == service_id
                            assert approval.connection_id == connection_id and approval.claimed_at is None
                            assert approval.encrypted_receipt is None and json.loads(
                                get_encryption_service().decrypt(approval.encrypted_arguments)) == {"code":item_code}
                            approval_id = approval.id
                            assert await answer_action(approval_id, user_id=owner_id, approved=not denied,
                                                       remember=scenario == "production_ask_remembered")
                            if scenario == "production_ask":
                                checkpoint = read_checkpoint_payload(waiting.encrypted_checkpoint)
                                [proposal] = checkpoint["data"]["rust_tool_turn"]["entries"][0]["receipts"]
                                # Probe the same owner API against the real approved continuation, with different arguments.
                                with pytest.raises(ToolCallRejectedError, match="continuation is invalid"):
                                    await authorization.claim_action(authorization.AuthorizationAction(
                                        agent_id=agent_id, service_id=service_id, connection_id=connection_id,
                                        runtime="internal", context_key=context_key, callback_key=proposal["operation_id"],
                                        name="lookup", arguments={"code":"UNAPPROVED-SYNTHETIC"},
                                        configuration={}, continuation=proposal["continuation"],
                                    ), require_ask=True)
                                assert not remote_calls
                        assert await wake_authorization_context(agent_id, context_key)
                        if revoked:
                            async with get_db_session():
                                await set_connection_function_state(connection_id, "lookup", "disabled")
                        if scenario == "production_ask_rotated":
                            await rotate_connection()
                        if scenario == "production_ask_transport_changed":
                            assert replacement is not None
                            async with get_db_session() as writer:
                                previous = await writer.get(ServiceModel, service_id)
                                assert previous is not None
                                # Keep the exact Service/Connection IDs. The
                                # alternative is a live HTTP server. Its
                                # availability must not reuse old transport consent.
                                previous.mcp_config = {"type": "http", "url": replacement[0],
                                    "headers": {"Authorization": "Bearer synthetic-mcp-key"}}
                                previous.capabilities = ["http.mcp"]
                        if replacement_trace is not None:
                            assert chat_context is not None
                            # Same Service, connection, effect policy and schema, but a different configured argv.
                            updated = await chat_context["client"].put(f"/api/services/{service_id}",
                                headers=chat_context["headers"], json={"mcp_config": {
                                    **config, "args": [str(fixture), str(replacement_trace), outcome],
                                }})
                            assert updated.status_code == 200, updated.text
                        if scenario == "production_ask_rebound":
                            async with get_db_session() as writer:
                                old = await writer.get(Connection, connection_id)
                                assert old is not None
                                old.active = False
                                replacement = Connection(agent_id=agent_id, service_id=service_id, active=True, singleton_key=None)
                                writer.add(replacement)
                                await writer.flush()
                                await set_connection_function_state(replacement.id, "lookup", "ask", commit=False)
                        _, lease, work = await start_chat("rust-stdio-decision", expected_round=round_id, previous_lease=lease)
                        if scenario in {"ask_consumed", "production_ask_resume"}:
                            await interrupt_chat_after_read(work)
                            async with get_db_session() as observer:
                                ended = await observer.get(ActionAuthorization, approval_id)
                                assert ended is not None and ended.status == "completed" and ended.encrypted_receipt
                                sealed_before_resume = ended.encrypted_receipt
                            _, lease, work = await start_chat("rust-stdio-consumed", expected_round=round_id, previous_lease=lease)
                        await work
                    if blocked_recovery or blocked_approval:
                        # The scheduler offers a bounded last attempt when no
                        # mutation was started, without reopening an approval.
                        async with get_db_session() as observer:
                            frozen = await observer.get(ConversationRound, round_id)
                            assert frozen is not None and frozen.status == "FROZEN" and frozen.lease_token is None
                            assert len(requests) == 1
                            assert attempted_reads() == ([] if revoked or drift else [item_code])
                        _, lease, work = await start_chat("rust-external-read-last-recovery", expected_round=round_id, previous_lease=lease)
                        await work
                    lineage = LLMCall.conversation_round_id == round_id
                else:
                    claim = await deep._claim()
                    assert claim is not None
                    submission_id = claim[0]
                    work = asyncio.create_task(deep._run(*claim))
                    if recovery:
                        paused = asyncio.create_task(boundary.wait())
                        try:
                            done, _ = await asyncio.wait({paused, work}, return_when=asyncio.FIRST_COMPLETED)
                            assert paused in done
                        finally:
                            paused.cancel()
                            await asyncio.gather(paused, return_exceptions=True)
                        work.cancel()
                        await asyncio.gather(work, return_exceptions=True)
                        if scenario == "changed_on_recovery":
                            await rotate_connection()
                        elif scenario == "requires_new_approval":
                            async with get_db_session():
                                await set_connection_function_state(connection_id, "lookup", "ask")
                        resumed = await deep._claim()
                        assert resumed is not None and resumed.submission == submission_id and resumed.lease != claim.lease
                        await deep._run(*resumed)
                    else:
                        await work
                    if scenario == "ask":
                        assert remote_calls == []
                        async with get_db_session() as observer:
                            submission = await observer.get(DeepSubmission, submission_id)
                            assert submission.state == "waiting_approval" and submission.lease_token is None
                            context = f"deep:{submission.session_id}:submission:{submission_id}"
                            [approval] = list(await observer.scalars(select(ActionAuthorization).where(
                                ActionAuthorization.context_key == context,
                            )))
                            assert approval.capability_name == "lookup"
                            assert await answer_action(approval.id, user_id=owner_id, approved=True)
                        assert await deep._wake_authorization_context(agent_id, context)
                        resumed = await deep._claim()
                        assert resumed is not None and resumed.submission == submission_id and resumed.lease != claim.lease
                        await deep._run(*resumed)
                    lineage = LLMCall.deep_submission_id == submission_id

        async with get_db_session() as observer:
            ledger = list(await observer.scalars(select(LLMCall).where(lineage, LLMCall.llm_id == model_id)))
            blocked = blocked_recovery or blocked_approval
            assert len(requests) == len(ledger) == (0 if compatibility else 1 if blocked else 2)
            assert all(call.status == "completed" for call in ledger)
            if sonnet:
                assert all(call.provider_code == "anthropic-api" and call.requested_model == model_code
                           and call.effective_model == "claude-sonnet-4-6"
                           and call.fallback_from_llm_id is None for call in ledger)
            if entry == "task":
                saved = await observer.get(Task, task_id)
                assert saved is not None and saved.status == TaskStatus.SUCCESS, saved.last_error
                assert saved.get_execution_result().result == answer
                receipts = list(await observer.scalars(select(TaskMcpReceipt).where(TaskMcpReceipt.task_id == task_id)))
                assert [(receipt.tool_name, receipt.acknowledged) for receipt in receipts] == (
                    [] if changed else [(read_tool, True)]
                )
            elif entry == "deep":
                submission = await observer.get(DeepSubmission, submission_id)
                assert submission.state == ("failed" if blocked_recovery else "completed")
                if not blocked_recovery:
                    assert (await observer.get(Message, submission.response_message_id)).text == answer
                if scenario == "requires_new_approval":
                    assert not list(await observer.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"deep:{submission.session_id}:submission:{submission_id}",
                    )))
            else:
                outputs = list(await observer.scalars(select(Message.text).where(
                    Message.messenger_room_id == room_id, Message.direction == "outbound",
                )))
                assert outputs == ([] if compatibility or blocked else [answer])
                if stdio_trace is not None or production_ask:
                    saved = await observer.get(ConversationRound, round_id)
                    assert saved is not None
                    if compatibility:
                        assert "app.harness.conversation_interrupt" in (saved.last_error or "")
                    elif blocked:
                        assert saved.status == "ERROR_RESOLVED" and saved.last_error
                    else:
                        assert saved.status == "SUCCEEDED"
                    approvals = list(await observer.scalars(select(ActionAuthorization).where(
                        ActionAuthorization.context_key == f"round:{round_id}",
                    )))
                    if chat_ask:
                        [approval] = approvals
                        assert approval.id == approval_id
                        if revoked or drift:
                            assert approval.status not in {"executing", "completed"} and approval.encrypted_receipt is None
                        elif native_unavailable:
                            assert approval.status == "outcome_unknown" and approval.encrypted_receipt is None
                        elif denied:
                            assert approval.status == "denied" and approval.encrypted_receipt is None
                        else:
                            assert approval.status == "completed" and approval.encrypted_receipt
                            if sonnet and scenario == "production_ask_resume":
                                assert approval.encrypted_receipt == sealed_before_resume
                                assert verified_owner_receipts == [(approval_id, round_id, read_tool)]
                            if scenario == "production_ask_remembered":
                                assert approval.mode == "enabled" and approval.policy_source == "connection"
                    else:
                        assert not approvals
        expected = (0 if changed or compatibility or denied or revoked or drift
                    else 2 if scenario == "recover" else 1)
        assert attempted_reads() == [item_code] * expected
        if replacement_trace is not None and replacement_trace.exists():
            # A fresh catalogue may be queried, but the new command must
            # neither inherit nor consume the previous command's one-use Ask.
            assert "lookup" not in replacement_trace.read_text().splitlines()
        if sonnet and scenario != "production_ask_resume":
            assert not verified_owner_receipts
        if blocked_approval and not production_ask:
            assert progress.await_count > 0
            assert all("Synthetic label" not in call.args[1].model_dump_json() for call in progress.await_args_list)
        sdk.assert_not_called()
        assert legacy_attempts == (["app.harness.conversation_interrupt"] if compatibility else [])
    finally:
        if work is not None and not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
        await runner.cleanup()
