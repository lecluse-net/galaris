"""One signed, already Enabled MCP read through the real Chat worker."""

import asyncio
import json
from datetime import datetime, timedelta, timezone
from typing import Literal
from uuid import uuid4

import pytest
from aiohttp import web
from pydantic import TypeAdapter
from sqlalchemy import select, text

from app.chat.tests.test_native_facade import _scope
from app.connection.models import Connection, ConnectionParam, ServiceFunctionState
from app.conversation.models import ConversationRound
from app.llm import LlmProfile
from app.llm.models import LLMCall, LLMProviderPermit
from app.llm.provider_models import LLM, LLMProvider
from app.messenger import create_internal_room
from app.messenger.models import Message
from app.services.models import Service
from app.services.schemas import McpAuth, McpConfig
from app.topic import Topic
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.user.user_service import encrypt_password
from core.util import get_encryption_service
from tests.conftest import responses_sse  # noqa: F401

from .standalone_site import configure_empty_normal_chat
from .test_standalone_round import _standalone


SERVICE = "synthetic_petals"
TOOL = "lookup"
PUBLIC = f"{SERVICE}_{TOOL}"
MODEL = "gpt-4o-synthetic-petal-lookup"
SECRET = "synthetic-connection-read-bearer"
QUESTION = "How many blue petals are in the synthetic catalogue?"
ANSWER = "The synthetic catalogue contains five blue petals."
ARGUMENT = {"kind": "blue"}
SECOND_ARGUMENT = {"kind": "white"}
COMPARISON = "The synthetic catalogue contains five blue petals and eight white petals."
SCHEMA = {"type": "object", "properties": {"kind": {"type": "string"}},
          "required": ["kind"], "additionalProperties": False}


@pytest.mark.asyncio
@pytest.mark.parametrize(("transport", "outcome"), [
    ("http", "ok"), ("http", "role-revoked"), ("http", "route-revoked"),
    ("http", "unknown-read"), ("http", "resume-receipt"),
    ("sse", "ok"), ("sse", "route-revoked"), ("sse", "ask-after-discovery"),
    ("sse", "ask-at-admission"), ("sse", "unknown-read"), ("sse", "resume-receipt"),
    ("sse", "enum-ok"), ("sse", "enum-invalid-choice"), ("sse", "enum-role-revoked"),
    ("sse", "enum-duplicate-choices"), ("sse", "enum-oversized-choices"),
    ("http", "nullable-ok"), ("sse", "nullable-omitted"), ("sse", "nullable-literal"),
    ("sse", "nullable-invalid-choice"), ("sse", "nullable-missing-required"),
    ("sse", "nullable-permissive-branch"), ("sse", "nullable-role-revoked"),
    ("sse", "nullable-resume-receipt"),
    ("sonnet-sse", "ok"), ("sonnet-sse", "route-revoked"), ("sonnet-sse", "ask-at-admission"),
    ("sonnet-sse", "unknown-read"), ("sonnet-sse", "resume-receipt"),
    ("sonnet-http", "ok"), ("sonnet-http", "role-revoked"), ("sonnet-http", "ask-at-admission"),
    ("sonnet-http", "ask-after-discovery"), ("sonnet-http", "unknown-read"),
    ("sonnet-http", "resume-receipt"), ("sonnet-http", "transport-drift"),
    ("sonnet-http", "legacy-resume-receipt"),
    ("sonnet-http", "compare-two"), ("sonnet-http", "compare-revoked"),
    ("sonnet-http", "compare-duplicate-id"), ("sonnet-http", "compare-truncated"),
    ("sonnet-http", "compare-unknown-second"), ("sonnet-http", "compare-resume-two"),
])
async def test_standalone_conversation_uses_only_its_live_enabled_read(
    committed_database, unused_tcp_port_factory, responses_sse, monkeypatch, transport, outcome,
) -> None:
    sonnet = transport.startswith("sonnet-")
    transport = transport.removeprefix("sonnet-")
    provider_code = "anthropic-api" if sonnet else "openai-api"
    model_name = "claude-sonnet-4-6" if sonnet else MODEL
    choices = outcome.startswith("enum-")
    nullable = outcome.startswith("nullable-")
    outcome = outcome.removeprefix("enum-").removeprefix("nullable-")
    legacy = outcome == "legacy-resume-receipt"
    if legacy:
        outcome = "resume-receipt"
    compare = outcome.startswith("compare-")
    compare_success = outcome in {"compare-two", "compare-resume-two"}
    serial = sonnet and transport == "http" and not legacy
    question = "Compare the blue and white petal counts in the synthetic catalogue." if compare else QUESTION
    enum_values = ["blue", "white"]
    if outcome == "duplicate-choices":
        enum_values = ["blue", "blue"]
    elif outcome == "oversized-choices":
        enum_values = ["blue", *(f"category-{index}-" + "x" * 100 for index in range(90))]
    schema = {**SCHEMA, "properties":{"kind":{"type":"string", "enum":enum_values}}} if choices else SCHEMA
    requested = {"kind":"red"} if outcome == "invalid-choice" else ARGUMENT
    if nullable:
        # Match the schema of a real Optional Literal parameter, retaining the
        # provider's distinction between omission and an explicit JSON null.
        locale = TypeAdapter(Literal["en", "fr"] | None).json_schema()
        if outcome != "missing-required":
            locale["default"] = None
        if outcome == "permissive-branch":
            locale["anyOf"][0] = {}  # Would allow arbitrary values if only the null branch were checked.
        schema = {**SCHEMA, "properties":{**SCHEMA["properties"], "locale":locale}}
        if outcome == "missing-required":
            schema["required"] = ["kind", "locale"]
        requested = (ARGUMENT if outcome in {"omitted", "missing-required"} else
                     {**ARGUMENT, "locale": {"literal":"fr", "invalid-choice":"unknown"}.get(outcome)})
    bad_arguments = outcome in {"invalid-choice", "missing-required"}
    port = unused_tcp_port_factory()
    password = "Synthetic read workshop 84"
    async with get_db_session() as writer:
        agent, owner, _ = await _scope(writer)
        await configure_empty_normal_chat(writer, agent.id)
        grants = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(("CHAT_ACCESS", "CHAT_SEND", "TOPIC_ACCESS")))))
        role = Role(code=f"synthetic-chat-read-{uuid4().hex[:8]}", privileges=grants)
        writer.add(role)
        owner.email = owner.email.replace("@example.test", "@example.com")
        owner.hashed_password = encrypt_password(password)
        await writer.flush()
        writer.add(Assignment(user_id=owner.id, role_id=role.id, is_default=True))
        await writer.execute(text("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback"))
        topic = Topic(title="Synthetic petal catalogue")
        writer.add(topic)
        provider = await writer.scalar(select(LLMProvider).where(LLMProvider.catalog_code == provider_code))
        if provider is None:
            provider = LLMProvider(name="Synthetic petal model host", catalog_code=provider_code)
            writer.add(provider)
        provider.base_url = f"http://127.0.0.1:{port}/v1"
        provider.api_key = get_encryption_service().encrypt("synthetic-provider-only")
        provider.is_active = True
        provider.max_concurrent_calls = 1
        model = LLM(provider=provider, llm_name=model_name, code="synthetic-petal-lookup", label="Synthetic petals",
                    cost_per_input_token=1, cost_per_output_token=2)
        writer.add(model)
        await writer.flush()
        profile = LlmProfile(label="Synthetic petal reader", text_low_llm_id=model.id,
                             text_low_reasoning_effort="none" if sonnet else None)
        service = Service(code=SERVICE, label="Synthetic Petals", description="Read synthetic data",
            catalog={"version":"1.0.0", "plugin_code":"synthetic.petals", "plugin_version":"1.0.0"},
            capabilities=[f"{transport}.mcp"], conversation_tools={"external":[TOOL]},
            connection_schema={"params":{"token":{"type":"password","label":"Synthetic token","default":""}}},
            mcp_config=McpConfig(type=transport, url=f"http://127.0.0.1:{port}/mcp", timeout=6,
                                 auth=McpAuth(type="bearer", param="token")).model_dump(mode="json"))
        writer.add_all([profile, service])
        await writer.flush()
        agent.profile_id = profile.id
        account = Connection(agent_id=agent.id, service_id=service.id, active=True)
        writer.add(account)
        await writer.flush()
        writer.add_all([ConnectionParam(connection_id=account.id, param_name="token", param_value=SECRET),
                        ServiceFunctionState(service_id=service.id, function_name=TOOL, enabled=True,
                            state="ask" if outcome == "ask-at-admission" else "enabled")])
        room = await create_internal_room(actor_user_id=owner.id, agent_id=agent.id,
                                          label="Synthetic petal round", topic_id=topic.id)
        assert room is not None
        room_id, agent_id, owner_id, email, role_id, account_id, provider_id = (
            room.id, agent.id, owner.id, owner.email, role.id, account.id, provider.id,
        )
        send_grant = next(grant.id for grant in grants if grant.code == "CHAT_SEND")
        service_id = service.id
        if legacy:
            # Only this disposable DB seeds a v1 admission marker, inside the real POST's transaction.
            # The worker must use its v1 ledger and encrypted receipt across a real process interruption.
            await writer.execute(text("""CREATE FUNCTION public.synthetic_sonnet_v1() RETURNS trigger LANGUAGE plpgsql
                AS $$ BEGIN
                    IF NEW.direction='inbound' AND NEW.metadata#>>'{standalone_conversation_text,version}'
                        = 'local-text/anthropic-http-serial-read-v1' THEN
                        NEW.metadata=jsonb_set(NEW.metadata,'{standalone_conversation_text,version}',
                            to_jsonb('local-text/anthropic-http-read-v1'::text));
                    END IF;
                    RETURN NEW;
                END $$"""))
            await writer.execute(text("""CREATE TRIGGER synthetic_sonnet_v1 BEFORE UPDATE OF metadata
                ON public.messenger_messages FOR EACH ROW EXECUTE FUNCTION public.synthetic_sonnet_v1()"""))
        database = await writer.scalar(text("SELECT current_database()"))
        await writer.commit()
    assert database is not None
    if choices or nullable or sonnet:
        # The listener executable is resolved absolutely by _standalone. No
        # Python executable or compatibility runner is on the child's PATH.
        monkeypatch.setenv("PATH", "/nonexistent")

    asked, release_ask, read_started, release_read = (asyncio.Event() for _ in range(4))
    second_proposed, release_proposal, second_started, release_second = (asyncio.Event() for _ in range(4))
    if outcome != "compare-revoked":
        release_proposal.set()
    requests, calls, mcp_methods = [], [], []
    sessions: dict[str, asyncio.Queue[str]] = {}
    listed, invoked = [], []

    async def responses(request):
        body = await request.json()
        requests.append(body)
        assert body["model"] == MODEL and body["stream"] is True and body["store"] is False
        assert SECRET not in json.dumps(body)
        if len(requests) == 1:
            assert body["tools"] == [{"type":"function", "name":PUBLIC, "description":"Count synthetic petals",
                                     "parameters":schema, "strict":False}]
            assert body["parallel_tool_calls"] is False and body["input"][-1]["content"] == QUESTION
            asked.set()
            await release_ask.wait()
            content = {"type":"function_call", "id":"fc_synthetic_petals", "call_id":"call_synthetic_petals",
                       "name":PUBLIC, "arguments":json.dumps(requested), "status":"completed"}
        else:
            assert len(requests) == 2 and not body.get("tools")
            assert body["input"][-2]["call_id"] == body["input"][-1]["call_id"] == "call_synthetic_petals"
            assert json.loads(body["input"][-1]["output"])["structuredContent"] == {"count":5}
            content = {"id":"synthetic_petals_answer", "type":"message", "role":"assistant", "status":"completed",
                       "content":[{"type":"output_text", "text":ANSWER}]}
        return web.Response(content_type="text/event-stream", text=responses_sse({
            "id":f"resp_synthetic_petals_{len(requests)}", "object":"response", "status":"completed", "model":MODEL,
            "output":[content], "usage":{"input_tokens":9, "output_tokens":6, "total_tokens":15},
        }))

    async def chat_completions(request):
        body = await request.json()
        requests.append(body)
        assert request.headers["Authorization"] == "Bearer synthetic-provider-only"
        assert body["model"] == model_name and body["stream"] is True
        assert body["stream_options"] == {"include_usage": True} and SECRET not in json.dumps(body)
        assert "input" not in body and "store" not in body and "reasoning_effort" not in body
        def verify_pair(previous, result, tool_id, arguments, count):
            assert previous["role"] == "assistant" and previous["tool_calls"] == [{"id":tool_id,
                "type":"function","function":{"name":PUBLIC,"arguments":json.dumps(arguments, separators=(",", ":"))}}]
            assert result["role"] == "tool" and result["tool_call_id"] == tool_id
            assert json.loads(result["content"])["structuredContent"] == {"count":count}

        def deltas_for(tool_id, arguments):
            raw = json.dumps(arguments)
            return [{"role":"assistant", "tool_calls":[{"index":0,"id":tool_id,
                "type":"function","function":{"name":PUBLIC,"arguments":raw[:4]}}]},
                {"tool_calls":[{"index":0,"function":{"arguments":raw[4:]}}]}]

        first_id = "call_synthetic_petals"
        second_id = "call_synthetic_white_petals"
        if len(requests) == 1:
            assert body["messages"][-1] == {"role":"user", "content":question}
            assert body["tools"] == [{"type":"function", "function":{"name":PUBLIC,
                "description":"Count synthetic petals", "parameters":schema}}]
            asked.set()
            await release_ask.wait()
            deltas, reason = deltas_for(first_id, requested), "tool_calls"
        elif len(requests) == 2:
            verify_pair(*body["messages"][-2:], first_id, requested, 5)
            if not compare:
                assert ("tools" in body) == serial
            if compare and "tools" in body:
                assert body["tools"] == requests[0]["tools"]
                second_proposed.set()
                await release_proposal.wait()
                fresh_id = first_id if outcome == "compare-duplicate-id" else second_id
                deltas, reason = deltas_for(fresh_id, SECOND_ARGUMENT), "tool_calls"
            else:
                # The exact baseline offers no second lookup; the model can only report the first value.
                deltas, reason = [{"role":"assistant","content":ANSWER}], "stop"
        else:
            assert compare and len(requests) == 3 and "tools" not in body
            verify_pair(*body["messages"][-4:-2], first_id, requested, 5)
            verify_pair(*body["messages"][-2:], second_id, SECOND_ARGUMENT, 8)
            deltas, reason = [{"role":"assistant","content":COMPARISON}], "stop"
        common = {"id":f"chat_synthetic_petals_{len(requests)}", "object":"chat.completion.chunk", "model":model_name}
        frames = [{**common,"choices":[{"index":0,"delta":delta,"finish_reason":None}]} for delta in deltas]
        frames += [{**common,"choices":[{"index":0,"delta":{},"finish_reason":reason}]},
                   {**common,"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":6,"total_tokens":15}}]
        end = "" if outcome == "compare-truncated" and len(requests) == 2 else "data: [DONE]\n\n"
        return web.Response(content_type="text/event-stream", text="".join(
            f"data: {json.dumps(frame)}\n\n" for frame in frames) + end)

    async def result(method, frame, session):
        if method == "server/discover":
            return {"supportedVersions":["2026-07-28"]}
        if method == "initialize":
            return {"protocolVersion":"2024-11-05"}
        if method == "tools/list":
            listed.append(session)
            allowed = {"name":TOOL,"description":"Count synthetic petals", "inputSchema":schema,
                       "annotations":{"readOnlyHint":True,"destructiveHint":False}}
            return {"tools":[allowed, {**allowed,"name":"unselected"}]}
        assert method == "tools/call" and frame["params"]["name"] == TOOL
        invoked.append(session)
        calls.append(frame["params"]["arguments"])
        read_started.set()
        await release_read.wait()
        if compare and frame["params"]["arguments"] == SECOND_ARGUMENT:
            second_started.set()
            await release_second.wait()
            return {"structuredContent":{"count":8}, "content":[], "isError":False}
        return {
            "content":[{"type":"text","text":f"Five blue petals. {SECRET}"}],"structuredContent":{"count":5},"isError":False,
        }

    async def mcp(request):
        assert request.headers["Authorization"] == f"Bearer {SECRET}"
        frame = await request.json()
        method = frame["method"]
        mcp_methods.append(method)
        session = request.query.get("session_id")
        if method == "notifications/initialized":
            assert session in sessions and "id" not in frame
            return web.Response(status=202)
        response = {"jsonrpc":"2.0", "id":frame["id"], "result":await result(method, frame, session)}
        if session is not None:
            assert session in sessions and "Mcp-Session-Id" not in request.headers
            await sessions[session].put(json.dumps(response))
            return web.Response(status=202)
        return web.json_response(response)

    async def sse(request):
        assert request.headers["Authorization"] == f"Bearer {SECRET}"
        assert request.headers["Accept"] == "text/event-stream"
        session = f"synthetic-session-{len(sessions) + 1}"
        pending: asyncio.Queue[str] = asyncio.Queue()
        sessions[session] = pending
        response = web.StreamResponse(headers={"Content-Type":"text/event-stream"})
        await response.prepare(request)
        mcp_methods.append("open")
        await response.write(f"event: endpoint\ndata: /rpc?session_id={session}\n\n".encode())
        while True:
            reply = await pending.get()
            await response.write(f"event: message\ndata: {reply}\n\n".encode())

    async def wait_round(predicate):
        async with asyncio.timeout(12):
            while True:
                async with committed_database.begin() as writer:
                    round_ = await writer.scalar(select(ConversationRound).where(ConversationRound.room_id == room_id))
                    if round_ is not None and predicate(round_):
                        return round_
                    if round_ is not None and round_.status in {"SUCCEEDED", "ERROR_RESOLVED"}:
                        pytest.fail(f"Unexpected terminal status {round_.status}: {round_.last_error}")
                await asyncio.sleep(.05)

    app = web.Application()
    app.router.add_post("/v1/responses", responses)
    if sonnet:
        app.router.add_post("/v1/chat/completions", chat_completions)
    if transport == "sse":
        app.router.add_get("/mcp", sse)
        app.router.add_post("/rpc", mcp)
    else:
        app.router.add_post("/mcp", mcp)
        if outcome == "transport-drift":
            app.router.add_get("/mcp", sse)
            app.router.add_post("/rpc", mcp)
    runner = web.AppRunner(app, shutdown_timeout=.5, handler_cancellation=transport == "sse" or outcome == "transport-drift")
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", port).start()
    receipt_saved = outcome in {"resume-receipt", "transport-drift", "compare-resume-two"}
    lost = outcome in {"unknown-read", "compare-unknown-second"} or receipt_saved
    success = outcome in {"ok", "omitted", "literal", "resume-receipt"} or compare_success
    discovery = (["open", "initialize", "notifications/initialized", "tools/list"] if transport == "sse"
                 else ["server/discover", "tools/list"])
    blocker = None
    try:
        async with _standalone(unused_tcp_port_factory(), database, crash=lost) as native:
            login = await native.post("/api/auth/login-json", json={"email":email,"password":password})
            assert login.status_code == 200, login.text
            headers = {"Authorization":f"Bearer {login.json()['access_token']}"}
            base = f"/api/chat/rooms/{room_id}"
            anchor = str(uuid4())
            draft = {"client_message_id":anchor,"text":question,"files":[],"resources":[],"effort":2,
                     "topic_id":None,"reply_to_message_id":None}
            saved = await native.put(f"{base}/draft", headers=headers, json={"expected_revision":0,
                "mutation_key":str(uuid4()), "content":draft})
            assert saved.status_code == 200, saved.text
            sent = await native.post(f"{base}/messages", headers=headers, json={"client_message_id":anchor,
                "text":question,"topic_id":None,"text_format":"composer_with_topic","expected_deep":False,
                "language":"en","draft_revision":1,"draft_file_keys":[]})
            if outcome == "ask-at-admission":
                assert sent.status_code == 501, sent.text
                assert requests == mcp_methods == calls == []
                async with committed_database.begin() as writer:
                    assert await writer.scalar(select(ConversationRound.id).where(ConversationRound.room_id == room_id)) is None
                return
            assert sent.status_code == 201, sent.text
            if outcome in {"duplicate-choices", "oversized-choices", "permissive-branch"}:
                rejected = await wait_round(lambda round_: round_.status == "ERROR_RESOLVED")
                assert rejected.delivery_state == "SKIPPED" and not rejected.effect_started
                assert requests == calls == [] and mcp_methods == discovery
                return
            await wait_round(lambda _: asked.is_set())
            async with committed_database.begin() as writer:
                marker = await writer.scalar(select(Message.metadata_["standalone_conversation_text"]).where(
                    Message.messenger_room_id == room_id, Message.direction == "inbound",
                ))
                assert marker is not None
                # The old executable recognizes the marker key but rejects an
                # unfamiliar version, even if an SSE Service turns into HTTP.
                assert marker["version"] == ("local-text/anthropic-http-serial-read-v1" if serial else
                    f"local-text/anthropic-{transport}-read-v1" if sonnet else
                    "local-text/sse-read-v1" if transport == "sse" else "local-text/v1")
                assert marker["read"]["tool"].get("transport") == ("sse" if transport == "sse" else None)
            refused = outcome in {"role-revoked", "route-revoked", "ask-after-discovery"}
            if refused:
                async with committed_database.begin() as writer:
                    if outcome == "role-revoked":
                        await writer.execute(text("DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:grant"),
                                             {"role":role_id,"grant":send_grant})
                    elif outcome == "route-revoked":
                        await writer.execute(text("UPDATE public.connections SET active=false WHERE id=:account"), {"account":account_id})
                    else:
                        await writer.execute(text("UPDATE public.service_function_state SET state='ask' "
                                                  "WHERE service_id=:service AND function_name=:tool"),
                                             {"service":service_id,"tool":TOOL})
            release_ask.set()
            if not refused and not bad_arguments:
                await asyncio.wait_for(read_started.wait(), 10)
                assert calls == [requested]
                if receipt_saved and not compare:
                    async with committed_database.begin() as writer:
                        call = LLMCall(provider_name="Synthetic blocker", started_at=datetime.now(timezone.utc))
                        writer.add(call)
                        await writer.flush()
                        blocker = call.id
                        writer.add(LLMProviderPermit(call_id=blocker, provider_id=provider_id, priority=1,
                            expires_at=datetime.now(timezone.utc) + timedelta(minutes=1)))
                if outcome != "unknown-read":
                    release_read.set()
                if outcome == "compare-revoked":
                    await wait_round(lambda _: second_proposed.is_set())
                    async with committed_database.begin() as writer:
                        await writer.execute(text("DELETE FROM public.role_privileges WHERE role_id=:role AND privilege_id=:grant"),
                                             {"role":role_id,"grant":send_grant})
                    release_proposal.set()
                if compare_success or outcome == "compare-unknown-second":
                    await wait_round(lambda _: second_started.is_set())
                    assert calls == [requested, SECOND_ARGUMENT]
                    if outcome == "compare-resume-two":
                        async with committed_database.begin() as writer:
                            call = LLMCall(provider_name="Synthetic blocker after the second read", started_at=datetime.now(timezone.utc))
                            writer.add(call)
                            await writer.flush()
                            blocker = call.id
                            writer.add(LLMProviderPermit(call_id=blocker, provider_id=provider_id, priority=1,
                                expires_at=datetime.now(timezone.utc) + timedelta(minutes=1)))
                    if outcome != "compare-unknown-second":
                        release_second.set()
            if not lost:
                await wait_round(lambda round_: round_.status == ("SUCCEEDED" if success else "ERROR_RESOLVED"))
            elif receipt_saved:
                def received(round_):
                    encrypted = round_.encrypted_checkpoint
                    if not encrypted:
                        return False
                    checkpoint = json.loads(get_encryption_service().decrypt(encrypted))
                    if serial:
                        assert checkpoint["version"] == "standalone-chat-read/anthropic-http-serial-v1"
                        return len(checkpoint["reads"]) == (2 if compare else 1) and checkpoint["started"] is None
                    if sonnet:
                        assert checkpoint["version"] == f"standalone-chat-read/anthropic-{transport}-v1"
                    return checkpoint["effect"] == "completed"
                await wait_round(received)
                assert len(requests) == (2 if compare else 1)

        if lost:
            async with committed_database.begin() as writer:
                await writer.execute(text("UPDATE public.conversation_rounds SET lease_expires_at = now() - interval '1 second' "
                                          "WHERE room_id=:room"), {"room":room_id})
                if blocker is not None:
                    await writer.execute(text("DELETE FROM public.llm_provider_permits WHERE call_id=:blocker"), {"blocker":blocker})
                if outcome == "transport-drift":
                    # Preserve the Service, account, endpoint, credential and schema. The same fixture now also
                    # serves SSE at that URL, but it must not inherit the Streamable HTTP checkpoint.
                    live = await writer.get(Service, service_id)
                    assert live is not None and live.mcp_config is not None
                    live.mcp_config = {**live.mcp_config, "type": "sse"}
                    live.capabilities = ["sse.mcp"]
            release_read.set()
            release_second.set()
        async with _standalone(unused_tcp_port_factory(), database):
            round_ = await wait_round(lambda round_: round_.status == ("SUCCEEDED" if success else "ERROR_RESOLVED"))
            await asyncio.sleep(.6)
        async with committed_database.begin() as writer:
            provider_calls = list(await writer.scalars(select(LLMCall).where(LLMCall.conversation_round_id == round_.id)))
            assert len(provider_calls) == len(requests) == (3 if compare_success else 2 if success or compare else 1)
            assert all(call.requester_user_id == owner_id and call.agent_id == agent_id for call in provider_calls)
            if outcome == "compare-truncated":
                assert [call.status for call in sorted(provider_calls, key=lambda call: call.started_at)][0] == "completed"
                assert sorted(provider_calls, key=lambda call: call.started_at)[1].status != "completed"
            else:
                assert all(call.status == "completed" for call in provider_calls)
            if sonnet:
                assert all(call.provider_code == provider_code and call.requested_model == model_name
                           and call.purpose == "conversation.text" for call in provider_calls)
                stems = {call.correlation_ref.split(":")[-2] for call in provider_calls}
                prefix = ("standalone-chat-read/anthropic-http-serial-v1:" if serial
                          else f"standalone-chat-read/anthropic-{transport}-v1:")
                assert all(call.correlation_ref.startswith(prefix) for call in provider_calls)
                assert stems == ({"first", "second", "answer"} if compare_success else
                    {"first", "second"} if serial and (success or compare) else {"first"} if serial else
                    {"ask", "answer"} if success else {"ask"})
            outbound = list(await writer.scalars(select(Message).where(Message.messenger_room_id == room_id, Message.direction == "outbound")))
            if success:
                assert len(outbound) == 1 and outbound[0].text == (COMPARISON if compare_success else ANSWER)
                assert outbound[0].reply_to == anchor
                assert round_.execution_result["tools_used"] == [PUBLIC]
                assert round_.execution_result["usage"]["requests"] == (3 if compare_success else 2)
                assert round_.encrypted_checkpoint is None and round_.delivery_state == "DELIVERED"
                assert round_.attempt_count == (2 if lost else 1)
            else:
                assert not outbound and round_.delivery_state == "SKIPPED"
                assert round_.attempt_count == 1
                if bad_arguments:
                    assert not round_.effect_started
        if refused:
            assert mcp_methods == discovery and calls == []
        elif bad_arguments:
            assert mcp_methods == discovery * 2 and calls == []
        else:
            second_called = compare_success or outcome == "compare-unknown-second"
            assert mcp_methods == discovery * 2 + ["tools/call"] + (discovery + ["tools/call"] if second_called else [])
            assert calls == ([requested, SECOND_ARGUMENT] if second_called else [requested])
            if transport == "sse":
                assert listed == ["synthetic-session-1", "synthetic-session-2"] and invoked == [listed[1]]
    finally:
        release_ask.set()
        release_read.set()
        release_proposal.set()
        release_second.set()
        await runner.cleanup()
