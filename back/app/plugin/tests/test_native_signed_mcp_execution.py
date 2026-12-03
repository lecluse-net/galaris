"""A copied signed MCP sheet performs bounded reads through the normal agent endpoint."""

import asyncio
from hashlib import sha256
import json

from aiohttp import web
from aiohttp.test_utils import TestServer
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
import pytest
from sqlalchemy import select

from app.agent.models import Agent, Title
from app.connection.models import Connection, ConnectionFunctionState, ConnectionParam, ServiceFunctionState
from app.mcp.models import AgentMcpToken
from app.services.models import Service
from core.authorize.models import Assignment, Privilege, Role
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util.encryption import encrypt_value
from core.util.token_hash import hash_token

from .test_native_document_plugin import _NUMERIC_BUILD, _standalone
from .test_native_mcp_service_preset import _archive
from .test_native_signed_rest_execution import _headers, _mcp


PLUGIN = "native.archive-mcp-read"
PRESET = "synthetic-mcp-archives"
LOCAL = "synthetic-local-mcp-archives"
PASSWORD = "Synthetic-signed-mcp-read-password-27"
RAW = "find_record"
PUBLIC = f"{LOCAL}_{RAW}"
SCHEMA = {"type": "object", "additionalProperties": False, "required": ["entry"],
          "properties": {"entry": {"type": "string", "minLength": 1, "maxLength": 22}}}


@pytest.mark.skipif(_NUMERIC_BUILD is None, reason="signed MCP execution requires packaged host metadata")
@pytest.mark.asyncio
@pytest.mark.parametrize("transport", ["http", "sse"], ids=["streamable-http", "legacy-sse"])
async def test_copied_signed_mcp_read_uses_current_agent_account_and_the_discovered_session(committed_database, tmp_path, transport):
    publisher, index_key = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    index_public = index_key.public_key().public_bytes_raw()
    origin = "https://catalogue.example.invalid/native-mcp-read/"
    catalogue = tmp_path / "catalogue"
    cache = catalogue / ".remote"
    cache.mkdir(parents=True)
    watermark = cache / sha256(origin.encode() + index_public).hexdigest()
    env = {"PLUGIN_CATALOG_DIRECTORY": str(catalogue), "PLUGIN_CATALOG_REMOTE_URL": origin,
           "PLUGIN_CATALOG_REMOTE_PUBLIC_KEY": index_public.hex()}
    events, calls, sessions = [], [], {}
    streams, closed = {}, {}
    waiting_for_catalogue, release_catalogue = asyncio.Event(), asyncio.Event()
    release_discovery = asyncio.Event()
    pause_one_catalogue = False
    stall_discovery = False
    redirect_one = False
    announce_foreign_origin = False

    def account_authority(request):
        account = request.match_info["account"]
        auth = request.headers.get("Authorization")
        assert auth == f"Bearer synthetic-external-account-{account}"
        return account, auth

    async def provider_message(frame, account, auth, session):
        method, identifier, params = frame["method"], frame.get("id"), frame["params"]
        events.append((account, method))
        assert frame["jsonrpc"] == "2.0" and sessions[session][0] == account
        response = {"jsonrpc": "2.0", "id": identifier}
        if method == "initialize":
            assert identifier is not None and not sessions[session][1]
            assert params["clientInfo"]["name"] == "Galaris" and params["capabilities"] == {}
            assert params["protocolVersion"] == "2025-11-25"
            return {**response, "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                "serverInfo": {"name": "Synthetic inventory read", "version": "1.0"}}}
        if method == "notifications/initialized":
            assert identifier is None
            sessions[session][1] = True
            return None
        assert sessions[session][1] and identifier is not None
        if method == "tools/list":
            if pause_one_catalogue and account == "one":
                waiting_for_catalogue.set()
                await asyncio.wait_for(release_catalogue.wait(), 4)
            values = [
                {"name": RAW, "description": f"Read an inventory record. {auth}", "inputSchema": SCHEMA,
                 "annotations": {"readOnlyHint": True}},
                {"name": "withhold_record", "description": "Not qualified for this endpoint", "inputSchema": SCHEMA,
                 "annotations": {"readOnlyHint": False, "destructiveHint": True}},
                {"name": "unclassified_record", "inputSchema": SCHEMA},
            ]
            if transport == "sse" and not params:
                return {**response, "result": {"tools": values[1:], "nextCursor": "remaining"}}
            assert params == ({"cursor": "remaining"} if transport == "sse" else {})
            sessions[session][2] = True
            return {**response, "result": {"tools": values[:1] if transport == "sse" else values}}
        assert method == "tools/call" and sessions[session][2]
        assert params["name"] == RAW and set(params) == {"name", "arguments"}
        entry = params["arguments"]["entry"]
        calls.append((account, auth, params["name"], entry, session))
        if entry == "stalled-read" and transport == "sse":
            return None  # The POST is acknowledged, but the SSE reply never arrives.
        if entry == "requires-input":
            return {**response, "result": {"resultType": "input_required", "requestState": "synthetic-continuation"}}
        result = {"content": [{"type": "text", "text": f"{account}: {entry}. {auth}"}],
                  "structuredContent": {"account": account, "entry": entry}, "isError": False}
        if entry == "mismatched-id":
            response["id"] += 1
        return {**response, "result": result}

    def event(data, kind="message"):
        return f"event: {kind}\r\ndata: {data}\r\n\r\n".encode()

    async def streamable(request):
        account, auth = account_authority(request)
        session = request.headers.get("Mcp-Session-Id")
        protocol = request.headers.get("Mcp-Protocol-Version")
        if request.method == "DELETE":
            assert session and sessions[session] == [account, True, True]
            assert protocol == "2025-11-25"
            del sessions[session]
            return web.Response(status=204)
        frame = await request.json()
        method = frame["method"]
        if method == "server/discover":
            events.append((account, method))
            if redirect_one and account == "one":
                return web.Response(status=302, headers={"Location": "/never"})
            if stall_discovery and account == "one":
                await release_discovery.wait()
            return web.json_response({"jsonrpc": "2.0", "id": frame["id"], "error": {"code": -32601, "message": "Legacy only"}})
        if method == "initialize":
            assert session is None
            session = f"synthetic-session-{account}-{len(events)}"
            sessions[session] = [account, False, False]
            return web.json_response(await provider_message(frame, account, auth, session), headers={"Mcp-Session-Id": session})
        assert session and sessions[session][0] == account and protocol == "2025-11-25"
        reply = await provider_message(frame, account, auth, session)
        if reply is None:
            return web.Response(status=202)
        if method == "tools/call":
            return web.Response(body=event(json.dumps(reply)), content_type="text/event-stream")
        return web.json_response(reply)

    async def open_sse(request):
        account, _ = account_authority(request)
        assert request.headers["Accept"] == "text/event-stream"
        events.append((account, "open"))
        if redirect_one and account == "one":
            return web.Response(status=302, headers={"Location": "/never"})
        if stall_discovery and account == "one":
            await release_discovery.wait()
            return web.Response(status=503)
        session = f"synthetic-session-{account}-{len(events)}"
        queue, disconnected = asyncio.Queue(), asyncio.Event()
        sessions[session] = [account, False, False]
        streams[session], closed[session] = queue, disconnected
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
        try:
            await response.prepare(request)
            target = (str(request.url.with_host("localhost").with_path("/never")) if announce_foreign_origin
                      else f"/exchange/{account}?session_id={session}")
            frame = event(target, "endpoint")
            await response.write(frame[:13])
            await response.write(frame[13:])
            while True:
                try:
                    message = await asyncio.wait_for(queue.get(), 0.05)
                except TimeoutError:
                    message = b": keep-alive\r\n\r\n"
                await response.write(message)
        except ConnectionResetError:
            pass
        finally:
            del sessions[session], streams[session]
            disconnected.set()
        return response

    async def sse_post(request):
        account, auth = account_authority(request)
        assert all(header not in request.headers for header in ("Mcp-Session-Id", "Mcp-Protocol-Version", "Mcp-Method"))
        session = request.query["session_id"]
        frame = await request.json()
        reply = await provider_message(frame, account, auth, session)
        if reply is not None:
            await streams[session].put(event(json.dumps(reply)))
        return web.Response(status=202)

    async def never(request):
        events.append(("redirected", request.path))
        return web.Response(status=418)

    upstream = web.Application()
    if transport == "sse":
        upstream.router.add_get("/inventory/{account}", open_sse, allow_head=False)
        upstream.router.add_post("/exchange/{account}", sse_post)
    else:
        upstream.router.add_route("*", "/inventory/{account}", streamable)
    upstream.router.add_route("*", "/never", never)
    identities, bearers, connections = {}, {}, {}

    async with committed_database.begin() as writer:
        rights = list(await writer.scalars(select(Privilege).where(Privilege.code.in_(["PLUGIN_EDIT", "SERVICE_EDIT"]))))
        assert len(rights) == 2
        role = Role(code="synthetic-signed-mcp-read-operator", privileges=rights)
        user = User(email="signed-mcp-read-operator@example.com", hashed_password=encrypt_password(PASSWORD), is_active=True)
        title = Title(label="Synthetic MCP Read Agent", gender="X")
        writer.add_all([role, user, title])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        for account in ("one", "two"):
            agent = Agent(code=f"signed-mcp-read-{account}", first_name="Synthetic", last_name=account,
                          title_id=title.id, user_id=user.id, agent_driver="internal")
            writer.add(agent)
            await writer.flush()
            identities[account] = (agent.id, agent.code)
            bearer = f"mcp_signed_fixture_read_{account}"
            bearers[account] = bearer
            writer.add(AgentMcpToken(agent_id=agent.id, token_encrypted=encrypt_value(bearer), token_hash=hash_token(bearer)))

    async with TestServer(upstream) as endpoint, _standalone(settings.POSTGRES_DB, publisher.public_key().public_bytes_raw().hex(),
                                                            approved=False, environment=env) as native:
        response = await native.post("/api/auth/login-json", json={"email": "signed-mcp-read-operator@example.com", "password": PASSWORD})
        assert response.status_code == 200, response.text
        admin = _headers(response.json()["access_token"])
        definition = {"code": PRESET, "label": "Synthetic archive MCP", "capabilities": [f"{transport}.mcp"],
                      "catalog": {"version": "1.0.0", "minimum_galaris_version": "0.0.0"},
                      "mcp_config": {"type": transport, "url": "${connection:url}",
                                     "auth": {"type": "bearer", "param": "token"}, "timeout": 8},
                      "connection_schema": {"params": {"url": {"type": "string", "default": str(endpoint.make_url('/never'))},
                                                         "token": {"type": "password"}}}}
        blob = _archive(tmp_path / "signed", publisher, PLUGIN, definition)
        upload = {"file": ("synthetic-mcp-read.zip", blob, "application/zip")}
        preview = await native.post("/api/plugins/preview", headers=admin, files=upload)
        assert preview.status_code == 200 and preview.json()["compatibility"] == "supported", preview.text
        receipt = {field: preview.json()[field] for field in ("digest", "host_identity")}
        installed = await native.post("/api/plugins/install", headers=admin, files=upload, data=receipt)
        assert installed.status_code == 200 and not installed.json()["active"], installed.text

        async def change(operation):
            return await native.post(f"/api/plugins/{PLUGIN}/1.0.0/{operation}", headers=admin,
                                     json={"host_identity": receipt["host_identity"]})

        active = await change("activate")
        assert active.status_code == 200 and active.json()["active"], active.text

        async def presets():
            response = await native.get("/api/services/catalog", headers=admin)
            assert response.status_code == 200, response.text
            return [entry["definition"] for entry in response.json()["entries"] if entry["definition"]["code"] == PRESET]

        [preset] = await presets()
        assert not events
        async with committed_database() as reader:
            assert await reader.scalar(select(Service).where(Service.code.in_([PRESET, LOCAL]))) is None
        created = await native.post("/api/services", headers=admin, json={**preset, "code": LOCAL, "label": "Local synthetic inventory"})
        assert created.status_code == 201, created.text
        service_id = created.json()["id"]
        assert not events

        async with committed_database.begin() as writer:
            assert await writer.scalar(select(Connection).where(Connection.service_id == service_id)) is None
            for name in (RAW, "withhold_record", "unclassified_record"):
                writer.add(ServiceFunctionState(service_id=service_id, function_name=name, state="enabled", enabled=True))
            for account in ("one", "two"):
                connection = Connection(service_id=service_id, agent_id=identities[account][0], active=True)
                writer.add(connection)
                await writer.flush()
                connections[account] = connection.id
                for name, value in {"url": str(endpoint.make_url(f"/inventory/{account}")),
                                    "token": encrypt_value(f"synthetic-external-account-{account}")}.items():
                    writer.add(ConnectionParam(connection_id=connection.id, param_name=name, param_value=value))

        initialize = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}
        crossed = await native.post(f"/api/mcp/{identities['two'][1]}", headers=_headers(bearers["one"]), json=initialize)
        assert crossed.status_code == 401 and not events
        async with (_mcp(native, identities["one"][1], bearers["one"]) as one,
                    _mcp(native, identities["two"][1], bearers["two"]) as two):
            assert not events
            [published] = await one.list_tools()
            assert published.name == PUBLIC and published.input_schema == SCHEMA
            assert published.annotations.read_only_hint is True
            assert "[redacted]" in published.description and "synthetic-external-account" not in published.description
            discovery_start = "open" if transport == "sse" else "server/discover"
            expected = [discovery_start, "initialize", "notifications/initialized", "tools/list"]
            if transport == "sse":
                expected.append("tools/list")
            assert events[:len(expected)] == [("one", name) for name in expected]

            async def call(client, entry="march", name=PUBLIC, **extra):
                return await client.call_tool(name, {"entry": entry, **extra}, raise_on_error=False, meta={
                    "traceparent": "00-11111111111111111111111111111111-2222222222222222-01",
                })

            for client, account in ((one, "one"), (two, "two")):
                response = await call(client)
                assert not response.is_error and response.structured_content == {"account": account, "entry": "march"}
                assert "Bearer [redacted]" in response.content[0].text
                assert calls[-1][:4] == (account, f"Bearer synthetic-external-account-{account}", RAW, "march")
                session = calls[-1][4]
                if transport == "sse":
                    await asyncio.wait_for(closed[session].wait(), 2)
                assert session not in sessions
            assert calls[0][4] != calls[1][4]
            invalid_reply = await call(two, "mismatched-id")
            assert invalid_reply.is_error and len(calls) == 3

            # Disallowed tools and invalid parameters cannot reach providers' tools/call.
            for name in (f"{LOCAL}_withhold_record", f"{LOCAL}_unclassified_record", f"{PRESET}_{RAW}"):
                assert (await call(one, name=name)).is_error
            assert (await call(one, connection_id=connections["two"])).is_error
            assert (await call(one, entry="x" * 23)).is_error
            assert len(calls) == 3
            before_extension = len(events)
            rogue = await native.post(f"/api/mcp/{identities['one'][1]}", headers=_headers(bearers["one"]), json={
                "jsonrpc": "2.0", "id": 38, "method": "tools/call",
                "params": {"name": PUBLIC, "arguments": {"entry": "march"}, "requestState": "synthetic-continuation"},
            })
            assert rogue.status_code == 200 and rogue.json()["error"]["code"] == -32602
            assert len(events) == before_extension
            redirect_one = True
            assert (await call(one)).is_error
            redirect_one = False
            assert len(calls) == 3 and not any(account == "redirected" for account, _ in events)
            if transport == "sse":
                before_endpoint = len(events)
                announce_foreign_origin = True
                try:
                    assert (await call(one)).is_error
                finally:
                    announce_foreign_origin = False
                assert events[before_endpoint:] == [("one", "open")] and len(calls) == 3

            async def set_budget(seconds):
                async with committed_database.begin() as writer:
                    service = await writer.get(Service, service_id)
                    service.mcp_config = {**service.mcp_config, "timeout": seconds}

            # A provider that never finishes negotiation cannot start another
            # session or extend the configured end-to-end budget.
            await set_budget(1)
            stall_discovery = True
            before_timeout = len(events)
            try:
                expired = await asyncio.wait_for(call(one), 4)
                assert expired.is_error and len(calls) == 3
                assert events[before_timeout:] == [("one", discovery_start)]
            finally:
                release_discovery.set()
                stall_discovery = False
            await set_budget(8)

            # A fresh policy check occurs after discovery and before executing in its session.
            pause_one_catalogue = True
            raced = asyncio.create_task(call(one))
            try:
                await asyncio.wait_for(waiting_for_catalogue.wait(), 4)
                async with committed_database.begin() as writer:
                    override = ConnectionFunctionState(connection_id=connections["one"], function_name=RAW,
                                                       state="ask", enabled=False)
                    writer.add(override)
                    await writer.flush()
                    override_id = override.id
            finally:
                release_catalogue.set()
            denied = await raced
            pause_one_catalogue = False
            assert denied.is_error and "requires approval" in denied.content[0].text and len(calls) == 3

            # The other positively authorized annotations remain negative despite enabled policy.
            assert not await one.list_tools(cache_mode="bypass") and len(calls) == 3
            before = len(events)
            assert (await call(one)).is_error and len(events) == before
            async with committed_database.begin() as writer:
                override = await writer.get(ConnectionFunctionState, override_id)
                await writer.delete(override)
                two_connection = await writer.get(Connection, connections["two"])
                two_connection.active = False
            assert (await call(two)).is_error and len(events) == before

            deactivated = await change("deactivate")
            assert deactivated.status_code == 200 and not deactivated.json()["active"], deactivated.text
            removed = await change("remove")
            assert removed.status_code == 200, removed.text
            index = json.dumps({"format_version": 1, "sequence": 1, "issued_at": "2021-01-01T00:00:00Z",
                                "expires_at": "2021-01-02T00:00:00Z", "releases": [], "revoked": [sha256(blob).hexdigest()]}).encode()
            pending = watermark.with_suffix(".pending")
            pending.write_bytes(index_key.sign(index) + index)
            pending.rename(watermark)
            assert not await presets() and len(events) == before
            saved = await call(one, "retained")
            assert not saved.is_error and saved.structured_content == {"account": "one", "entry": "retained"}
            assert len(calls) == 4
            continuation = await call(one, "requires-input")
            assert continuation.is_error and len(calls) == 5
            if transport == "sse":
                await set_budget(1)
                interrupted = await asyncio.wait_for(call(one, "stalled-read"), 4)
                assert interrupted.is_error and len(calls) == 6 and calls[-1][3] == "stalled-read"
                await asyncio.wait_for(asyncio.gather(*(state.wait() for state in closed.values())), 2)
    async with committed_database() as reader:
        copy = await reader.get(Service, service_id)
        assert copy.catalog == preset["catalog"] and copy.catalog["plugin_version"] == "1.0.0"
        assert set(await reader.scalars(select(Connection.id).where(Connection.service_id == service_id))) == set(connections.values())
    assert not sessions
