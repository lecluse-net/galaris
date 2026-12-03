"""Exercise the native MCP client against a synthetic Streamable HTTP server."""

import json
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from aiohttp import web
from fastmcp.tools.base import InputRequiredToolResult
from mcp import MCPError
from mcp.types import Tool

from app.services.native_mcp_http import NativeMcpEndpoint, NativeProxyTool, discover_native_mcp_tools
from core.native_runtime import RuntimeFeature, runtime_binary


@pytest.fixture(autouse=True)
def native_http_environment(monkeypatch):
    for key in ("http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"):
        monkeypatch.delenv(key, raising=False)
        monkeypatch.delenv(key.upper(), raising=False)


@pytest.mark.asyncio
@pytest.mark.parametrize("mode", ["modern", "legacy", "broken_cursor", "inventory_dev", "inventory_prod"])
async def test_discovers_a_paginated_tool_catalogue_and_closes_legacy_sessions(
    mode, unused_tcp_port, monkeypatch,
):
    if runtime_binary(RuntimeFeature.MCP_TOOL_DISCOVERY) is None:
        pytest.skip("This image has no Rust MCP discovery runtime")

    inventory = mode.startswith("inventory_")
    if mode == "inventory_prod" and runtime_binary(RuntimeFeature.MCP_HTTP_SESSIONS) is None:
        pytest.skip("This image has no production Rust MCP session support")
    modern = mode == "modern" or inventory
    version = "2026-07-28" if modern else "2025-11-25"
    events = []
    tool = {
        "name": "lookup",
        "title": "Synthetic lookup",
        "inputSchema": {"type": "object", "properties": {"code": {"type": "string"}}},
        "annotations": {"readOnlyHint": True},
        "_meta": {"fixture": "synthetic"},
    }

    async def remote(request):
        assert request.headers["Authorization"] == "Bearer synthetic-key"
        if request.method == "DELETE":
            events.append("close")
            assert request.headers["Mcp-Session-Id"] == "synthetic-session"
            assert request.headers["Mcp-Protocol-Version"] == version
            return web.Response(status=204)
        message = await request.json()
        method, params = message["method"], message["params"]
        events.append(method)
        envelope = {"jsonrpc": "2.0", "id": message.get("id")}
        if method == "server/discover":
            assert request.headers["Mcp-Method"] == method
            assert params["_meta"]["io.modelcontextprotocol/protocolVersion"] == "2026-07-28"
            capabilities = params["_meta"]["io.modelcontextprotocol/clientCapabilities"]
            if inventory:
                assert capabilities == {}
            else:
                assert "io.modelcontextprotocol/ui" in capabilities["extensions"]
            if modern:
                return web.json_response({**envelope, "result": {"supportedVersions": [version]}})
            return web.json_response({**envelope, "error": {"code": -32601, "message": "Method not found"}})
        if method == "initialize":
            assert params["protocolVersion"] == version
            return web.json_response({**envelope, "result": {"protocolVersion": version}},
                                     headers={"Mcp-Session-Id": "synthetic-session"})
        assert request.headers["Mcp-Protocol-Version"] == version
        if modern:
            assert request.headers["Mcp-Method"] == method
            assert "Mcp-Session-Id" not in request.headers
        else:
            assert request.headers["Mcp-Session-Id"] == "synthetic-session"
        if method == "notifications/initialized":
            assert "id" not in message
            return web.Response(status=202)
        assert method == "tools/list"
        if params.get("cursor") is None:
            return web.json_response({**envelope, "result": {"tools": [tool], "nextCursor": "page-two"}})
        assert params["cursor"] == "page-two"
        result = {"tools": [{**tool, "name": "inspect"}]}
        if mode == "broken_cursor":
            result["nextCursor"] = "page-two"
        reply = json.dumps({**envelope, "result": result})
        return web.Response(text=f": heartbeat\r\n\r\ndata: {reply}\r\n\r\n", content_type="text/event-stream")

    app = web.Application()
    app.router.add_route("*", "/mcp", remote)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        endpoint = f"http://127.0.0.1:{unused_tcp_port}/mcp"
        headers = {"Authorization": "Bearer synthetic-key"}
        if inventory:
            from app.services import mcp_client
            from app.services.facade import list_external_mcp_functions
            from app.services.schemas import Service
            from core import settings

            monkeypatch.setattr(settings, "APP_ENV", mode.removeprefix("inventory_"))

            def unexpected(*_args, **_kwargs):
                pytest.fail("A compatible inventory must use Rust MCP discovery.")

            monkeypatch.setattr(mcp_client, "build_mcp_client", unexpected)
            service = Service(
                code="synthetic", label="Synthetic",
                mcp_config={"type": "http", "url": endpoint, "auth": {"type": "bearer", "param": "token"}},
            )
            assert await list_external_mcp_functions(service, {"token": "synthetic-key"}) == [
                ("lookup", ""), ("inspect", ""),
            ]
        elif mode == "broken_cursor":
            with pytest.raises(RuntimeError, match="repeated cursor"):
                await discover_native_mcp_tools(endpoint, headers, mcp_apps=True)
        else:
            catalogue = await discover_native_mcp_tools(endpoint, headers, mcp_apps=True)
            assert catalogue is not None
            assert [item.name for item in catalogue] == ["lookup", "inspect"]
            assert catalogue[0].title == tool["title"]
            assert catalogue[0].input_schema == tool["inputSchema"]
            assert catalogue[0].annotations is not None and catalogue[0].annotations.read_only_hint
            assert catalogue[0].meta == tool["_meta"]
    finally:
        await runner.cleanup()

    expected = ["server/discover", "tools/list", "tools/list"]
    if not modern:
        expected[1:1] = ["initialize", "notifications/initialized"]
        expected.append("close")
    assert events == expected


@pytest.mark.asyncio
@pytest.mark.parametrize("auth", ["bearer", "oauth"])
async def test_production_inventory_keeps_the_compatibility_client(auth, monkeypatch):
    from app.services import mcp_client, mcp_loader
    from app.services.schemas import Service
    from core import settings

    monkeypatch.setattr(settings, "APP_ENV", "prod")
    # A previous image remains usable. OAuth remains on the authorized client
    # even with the new runtime, preserving its grant and refresh callbacks.
    def installed_runtime(feature):
        assert feature == RuntimeFeature.MCP_HTTP_SESSIONS
        return Path("synthetic-runtime") if auth == "oauth" else None

    discovery = AsyncMock(side_effect=AssertionError("Unsupported inventory must not start native discovery"))
    monkeypatch.setattr(mcp_loader, "runtime_binary", installed_runtime)
    monkeypatch.setattr(mcp_loader, "discover_native_mcp_tools", discovery)
    client = AsyncMock()
    client.__aenter__.return_value = client
    client.list_tools.return_value = [Tool.model_validate({"name": "lookup", "inputSchema": {"type": "object"}})]
    monkeypatch.setattr(mcp_client, "build_mcp_client", lambda *_args, **_kwargs: client)
    service = Service(
        code="synthetic", label="Synthetic",
        mcp_config={"type": "http", "url": "https://synthetic.example/mcp", "auth": {"type": auth}},
    )
    assert await mcp_loader.list_external_mcp_functions(service, {}) == [("lookup", "")]
    discovery.assert_not_awaited()


@pytest.mark.asyncio
@pytest.mark.parametrize("protocol", ["modern", "legacy", "legacy_advertised"])
@pytest.mark.parametrize("outcome", ["stream", "input", "redirect", "error", "invalid_result", "revoked"])
async def test_native_call_preserves_mcp_results_and_never_resubmits_after_dispatch(protocol, outcome, unused_tcp_port):
    if runtime_binary(RuntimeFeature.MCP_TOOL_INVOCATION) is None:
        pytest.skip("This image has no Rust MCP invocation runtime")
    legacy = protocol != "modern"
    negotiation = ["server/discover", "initialize", "notifications/initialized"] if legacy else ["server/discover"]
    methods = []
    progress = AsyncMock()
    ctx = SimpleNamespace(
        request_context=SimpleNamespace(meta={"progress_token": "fixture-progress", "fixture": "synthetic"}),
        input_responses=None, request_state=None if legacy else "opaque-state", report_progress=progress,
    )

    async def remote(request):
        assert request.path == "/mcp"
        assert request.headers["Authorization"] == "Bearer synthetic-key"
        if request.method == "DELETE":
            assert legacy
            assert request.headers["Mcp-Protocol-Version"] == "2025-11-25"
            assert request.headers["Mcp-Session-Id"] == "synthetic-call-session"
            assert "Mcp-Param-Code" not in request.headers
            methods.append("close")
            return web.Response(status=204)
        message = await request.json()
        method, params = message["method"], message["params"]
        methods.append(method)
        envelope = {"jsonrpc": "2.0", "id": message.get("id")}
        if method == "server/discover":
            assert request.headers["Mcp-Method"] == method
            assert request.headers["Mcp-Protocol-Version"] == "2026-07-28"
            assert "Mcp-Param-Code" not in request.headers
            if protocol == "legacy":
                return web.json_response({**envelope, "error": {"code": -32601, "message": "Method not found"}})
            if protocol == "legacy_advertised":
                return web.json_response({**envelope, "result": {"supportedVersions": ["2025-11-25"]}})
            return web.json_response({**envelope, "result": {"supportedVersions": ["2026-07-28"]}})
        if method == "initialize":
            assert legacy and params["protocolVersion"] == "2025-11-25"
            return web.json_response(
                {**envelope, "result": {"protocolVersion": "2025-11-25"}},
                headers={"Mcp-Session-Id": "synthetic-call-session"},
            )
        if legacy:
            assert request.headers["Mcp-Protocol-Version"] == "2025-11-25"
            assert request.headers["Mcp-Session-Id"] == "synthetic-call-session"
            assert "Mcp-Method" not in request.headers
            assert "Mcp-Name" not in request.headers
            assert "Mcp-Param-Code" not in request.headers
        else:
            assert request.headers["Mcp-Method"] == method
            assert request.headers["Mcp-Protocol-Version"] == "2026-07-28"
        if method == "notifications/initialized":
            assert legacy and "id" not in message
            return web.Response(status=202)
        assert method == "tools/call" and params["name"] == "lookup"
        assert params["arguments"]["code"] == "TEST-42"
        if legacy:
            assert "requestState" not in params
            assert "io.modelcontextprotocol/protocolVersion" not in params["_meta"]
        else:
            assert request.headers["Mcp-Name"] == "lookup"
            assert request.headers["Mcp-Param-Code"] == "TEST-42"
            assert params["requestState"] == "opaque-state"
        assert params["_meta"]["progressToken"] == "fixture-progress"
        assert params["_meta"]["fixture"] == "synthetic"
        if outcome == "redirect":
            return web.Response(status=307, headers={"Location": "/unexpected"})
        if outcome == "error":
            return web.json_response({
                **envelope, "error": {"code": -32602, "message": "Synthetic invalid parameters"},
            }, status=400)
        if outcome == "input":
            return web.json_response({
                **envelope, "result": {"resultType": "input_required", "requestState": "next-state"},
            })
        result = {
            "content": [{"type": "text", "text": "Synthetic result"}],
            "structuredContent": {"value": 42 if outcome == "invalid_result" else "synthetic"},
        }
        if outcome == "invalid_result":
            return web.json_response({**envelope, "result": result})
        events = [
            {"jsonrpc": "2.0", "method": "notifications/progress",
             "params": {"progressToken": token, "progress": 1, "total": 2, "message": "Synthetic progress"}}
            for token in ("unrelated", "fixture-progress")
        ] + [{**envelope, "result": result}]
        return web.Response(text="".join(f"data: {json.dumps(event)}\r\n\r\n" for event in events),
                            content_type="text/event-stream")

    def unexpected_sdk():
        pytest.fail("A submitted native invocation must never run again through the SDK")

    async def connection(name):
        assert name == "lookup"
        return NativeMcpEndpoint(
            f"http://127.0.0.1:{unused_tcp_port}/mcp", {"Authorization": "Bearer synthetic-key"},
        )

    tool = NativeProxyTool.from_mcp_tool(unexpected_sdk, Tool.model_validate({
        "name": "lookup",
        "inputSchema": {"type": "object", "properties": {"code": {"type": "string", "x-mcp-header": "Code"}}},
        "outputSchema": {"type": "object", "properties": {"value": {"type": "string"}}, "required": ["value"]},
    }))
    async def guard():
        assert methods == negotiation
        if outcome == "revoked":
            raise PermissionError("Synthetic lease revoked")

    tool.bind_native_connection(connection, guard, mcp_apps=False)
    app = web.Application()
    app.router.add_route("*", "/{route}", remote)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        if outcome == "revoked":
            with pytest.raises(PermissionError, match="lease revoked"):
                await tool.run({"code": "TEST-42"}, ctx)
        elif outcome == "redirect" or (legacy and outcome == "input"):
            with pytest.raises(RuntimeError, match="already submitted"):
                await tool.run({"code": "TEST-42"}, ctx)
        elif outcome == "error":
            with pytest.raises(MCPError, match="Synthetic invalid parameters"):
                await tool.run({"code": "TEST-42"}, ctx)
        elif outcome == "invalid_result":
            with pytest.raises(RuntimeError, match="output schema"):
                await tool.run({"code": "TEST-42"}, ctx)
        else:
            result = await tool.run({"code": "TEST-42"}, ctx)
            if outcome == "stream":
                assert result.structured_content == {"value": "synthetic"}
                assert result.content[0].text == "Synthetic result"
            else:
                assert isinstance(result, InputRequiredToolResult)
                assert result.input_required.request_state == "next-state"
    finally:
        await runner.cleanup()
    expected = negotiation if outcome == "revoked" else [*negotiation, "tools/call"]
    assert methods == ([*expected, "close"] if legacy else expected)
    if outcome == "stream":
        progress.assert_awaited_once_with(1, 2, "Synthetic progress")
    else:
        progress.assert_not_called()
