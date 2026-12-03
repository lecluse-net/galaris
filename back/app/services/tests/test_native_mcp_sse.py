"""Use a real synthetic legacy SSE peer with the bound Rust MCP client."""

import asyncio
import json
from contextlib import asynccontextmanager
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from aiohttp import web
from mcp.types import Tool

from app.services.native_mcp_http import NativeMcpEndpoint, NativeProxyTool, discover_native_mcp_tools
from core.native_runtime import RuntimeFeature, runtime_binary


_HEADERS = {"Authorization": "Bearer synthetic-sse"}
_TOOL = {
    "name": "lookup",
    "description": "Read a synthetic item.",
    "annotations": {"readOnlyHint": True},
    "inputSchema": {"type": "object", "properties": {"code": {"type": "string"}}},
}


@pytest.fixture(autouse=True)
def native_sse_runtime(monkeypatch):
    if runtime_binary(RuntimeFeature.MCP_SSE_TRANSPORT) is None:
        pytest.skip("This image has no Rust MCP event-stream runtime")
    for key in ("http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"):
        monkeypatch.delenv(key, raising=False)
        monkeypatch.delenv(key.upper(), raising=False)


def _event(data, name="message"):
    return f"event: {name}\r\ndata: {data}\r\n\r\n".encode()


@asynccontextmanager
async def _remote_sse(port, outcome):
    events = []
    session_opened = asyncio.Event()
    session_closed = asyncio.Event()
    replies = asyncio.Queue()

    async def stream(request):
        assert request.headers["Authorization"] == _HEADERS["Authorization"]
        assert request.headers["Accept"] == "text/event-stream"
        events.append("open")
        if outcome == "get_redirect":
            return web.Response(status=307, headers={"Location": "/unexpected"})
        response = web.StreamResponse(headers={"Content-Type": "text/event-stream; charset=utf-8"})
        await response.prepare(request)
        target = {
            "foreign": "http://127.0.0.1:1/unexpected?session_id=synthetic-session",
            "fragment": "rpc?session_id=synthetic-session#unexpected",
        }.get(outcome, "rpc?session_id=synthetic-session")
        endpoint = _event(target, "endpoint")
        await response.write(endpoint[:17])
        await response.write(endpoint[17:])
        session_opened.set()
        try:
            while (reply := await replies.get()) is not None:
                await response.write(reply)
        finally:
            session_closed.set()
        return response

    async def rpc(request):
        await session_opened.wait()
        assert request.headers["Authorization"] == _HEADERS["Authorization"]
        assert request.query["session_id"] == "synthetic-session"
        assert "Mcp-Method" not in request.headers and "Mcp-Session-Id" not in request.headers
        message = await request.json()
        method, params = message["method"], message["params"]
        events.append(method)
        envelope = {"jsonrpc": "2.0", "id": message.get("id")}
        if method == "initialize":
            assert params["protocolVersion"] == "2025-11-25"
            result = {"protocolVersion": "2024-11-05"}
        elif method == "notifications/initialized":
            assert "id" not in message
            return web.Response(status=202)
        elif method == "tools/list":
            if "cursor" not in params:
                result = {"tools": [_TOOL], "nextCursor": "second-page"}
            else:
                assert params["cursor"] == "second-page"
                result = {"tools": [{**_TOOL, "name": "inspect"}]}
                if outcome == "repeat_cursor":
                    result["nextCursor"] = "second-page"
        else:
            assert method == "tools/call" and params["name"] == "lookup"
            assert params["arguments"] == {"code": "SYN-42"}
            assert params["_meta"]["progressToken"] == "synthetic-progress"
            assert "Mcp-Param-Code" not in request.headers
            if outcome == "post_redirect":
                return web.Response(status=307, headers={"Location": "/unexpected"})
            if outcome == "interrupt":
                await replies.put(None)
                return web.Response(status=202)
            for token in ("unrelated", "synthetic-progress"):
                await replies.put(_event(json.dumps({
                    "jsonrpc": "2.0", "method": "notifications/progress",
                    "params": {"progressToken": token, "progress": 1, "total": 2, "message": "Synthetic progress"},
                })))
            result = {"content": [{"type": "text", "text": "Synthetic result"}]}
        await replies.put(_event(json.dumps({**envelope, "result": result})))
        return web.Response(status=202)

    async def unexpected(_request):
        events.append("unexpected")
        raise web.HTTPBadRequest()

    app = web.Application()
    app.router.add_get("/mcp/sse", stream)
    app.router.add_post("/mcp/rpc", rpc)
    app.router.add_route("*", "/unexpected", unexpected)
    runner = web.AppRunner(app, handler_cancellation=True, shutdown_timeout=2)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", port).start()
        yield f"http://127.0.0.1:{port}/mcp/sse", events, session_closed
    finally:
        await runner.cleanup()


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["pages", "repeat_cursor", "foreign", "fragment", "get_redirect"])
async def test_native_sse_discovery_preserves_the_original_session(outcome, unused_tcp_port):
    async with _remote_sse(unused_tcp_port, outcome) as (url, events, closed):
        async def discover():
            return await discover_native_mcp_tools(url, _HEADERS, mcp_apps=False, transport="sse")

        if outcome == "pages":
            tools = await discover()
            assert tools is not None
            assert [tool.name for tool in tools] == ["lookup", "inspect"]
        else:
            reason = {"repeat_cursor": "repeated cursor", "get_redirect": "redirects"}.get(outcome, "configured origin")
            with pytest.raises(RuntimeError, match=reason):
                await discover()
        if outcome != "get_redirect":
            await asyncio.wait_for(closed.wait(), 2)

    if outcome in {"pages", "repeat_cursor"}:
        assert events == ["open", "initialize", "notifications/initialized", "tools/list", "tools/list"]
    else:
        assert events == ["open"]


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["result", "revoke", "rotate", "interrupt", "post_redirect"])
async def test_native_sse_call_is_guarded_and_never_resubmitted(outcome, unused_tcp_port):
    progress = AsyncMock()
    ctx = SimpleNamespace(
        request_context=SimpleNamespace(meta={"progress_token": "synthetic-progress"}),
        input_responses=None, request_state=None, report_progress=progress,
    )
    async with _remote_sse(unused_tcp_port, outcome) as (url, events, closed):
        headers = _HEADERS

        async def connection(name):
            assert name == "lookup"
            return NativeMcpEndpoint(url, headers, "sse")

        async def guard():
            assert events == ["open", "initialize", "notifications/initialized"]
            if outcome == "revoke":
                raise PermissionError("Synthetic lease revoked")
            if outcome == "rotate":
                nonlocal headers
                headers = {"Authorization": "Bearer rotated-synthetic"}

        def unexpected_sdk():
            pytest.fail("A compatible native SSE call must not fall back to the SDK")

        tool = NativeProxyTool.from_mcp_tool(unexpected_sdk, Tool.model_validate(_TOOL))
        tool.bind_native_connection(connection, guard, mcp_apps=False)
        if outcome == "result":
            assert (await tool.run({"code": "SYN-42"}, ctx)).content[0].text == "Synthetic result"
            progress.assert_awaited_once_with(1, 2, "Synthetic progress")
        else:
            if outcome in {"revoke", "rotate"}:
                with pytest.raises(PermissionError, match="revoked" if outcome == "revoke" else "connection changed"):
                    await tool.run({"code": "SYN-42"}, ctx)
            else:
                with pytest.raises(RuntimeError, match="expected reply" if outcome == "interrupt" else "redirects"):
                    await tool.run({"code": "SYN-42"}, ctx)
            progress.assert_not_called()
        await asyncio.wait_for(closed.wait(), 2)

    expected = ["open", "initialize", "notifications/initialized"]
    if outcome not in {"revoke", "rotate"}:
        expected.append("tools/call")
    assert events == expected
