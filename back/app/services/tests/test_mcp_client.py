"""Verify administrative MCP discovery on a synthetic, origin-bound connection."""

import json

import httpx2 as httpx
import pytest
from aiohttp import web
from loguru import logger

from app.services.admin_network import PinnedMcpTransport
from app.services.mcp_client import build_mcp_client, list_mcp_tools_bounded
from app.services.schemas import Service


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["complete", "repeated-cursor", "tool-limit", "byte-limit"])
async def test_paginated_mcp_inventory_keeps_the_caller_transport_and_its_limits(
    outcome: str, unused_tcp_port: int,
) -> None:
    # This synthetic hostname works only through the HTTP client supplied by
    # the caller. Using a default client would bypass the pin and fail to connect.
    host = f"inventory.example.test:{unused_tcp_port}"
    url = f"http://{host}/mcp"
    token = "synthetic-catalogue-bearer"
    header_value = "synthetic-private-header"
    cursors: list[str | None] = []
    closed: list[str] = []
    log_lines: list[str] = []
    observed_methods: list[str] = []
    schema = {"type": "object", "properties": {"code": {"type": "string"}}}

    def descriptor(name: str, description: str = "Synthetic inventory item") -> dict[str, object]:
        return {"name": name, "description": description, "inputSchema": schema}

    async def remote(request: web.Request) -> web.Response:
        assert request.headers["Host"] == host
        assert request.headers["Authorization"] == f"Bearer {token}"
        assert request.headers["X-Private"] == header_value
        assert request.headers["Accept-Encoding"] == "identity"
        if request.method == "GET":
            # A separate listener is optional on Streamable HTTP.
            return web.Response(status=405)
        if request.method == "DELETE":
            closed.append(request.headers["Mcp-Session-Id"])
            return web.Response(status=204)
        message = await request.json()
        envelope = {"jsonrpc": "2.0", "id": message.get("id")}
        match message["method"]:
            case "server/discover":
                # Exercise compatibility with an initialized MCP session.
                return web.json_response({**envelope, "error": {"code": -32601, "message": "Method not found"}})
            case "initialize":
                return web.json_response(
                    {**envelope, "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "Synthetic inventory", "version": "1"},
                    }},
                    headers={"Mcp-Session-Id": "synthetic-catalogue-session"},
                )
            case "notifications/initialized":
                assert request.headers["Mcp-Session-Id"] == "synthetic-catalogue-session"
                return web.Response(status=202)
            case "tools/list":
                assert request.headers["Mcp-Session-Id"] == "synthetic-catalogue-session"
                cursor = message.get("params", {}).get("cursor")
                cursors.append(cursor)
                if cursor is None:
                    first = descriptor("lookup", "x" * 550_000) if outcome == "byte-limit" else descriptor("lookup")
                    return web.json_response({
                        **envelope, "result": {"tools": [first], "nextCursor": "page-two"},
                    })
                assert cursor == "page-two"
                if outcome == "tool-limit":
                    result = {"tools": [descriptor(f"item_{i}") for i in range(500)]}
                elif outcome == "byte-limit":
                    # Individual responses stay under the protocol's SSE limit.
                    result = {"tools": [descriptor("inspect", "x" * 550_000)]}
                else:
                    result = {"tools": [descriptor("inspect")]}
                    if outcome == "repeated-cursor":
                        result["nextCursor"] = "page-two"
                payload = json.dumps({**envelope, "result": result})
                return web.Response(text=f"data: {payload}\n\n", content_type="text/event-stream")
            case unexpected:
                return web.Response(status=400, text=f"Unexpected read-only MCP request: {unexpected}")

    async def observe_request(request: httpx.Request) -> None:
        observed_methods.append(request.method)

    application = web.Application()
    application.router.add_route("*", "/mcp", remote)
    runner = web.AppRunner(application)
    await runner.setup()
    sink = logger.add(lambda line: log_lines.append(str(line)), level="INFO")
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        tool = Service(
            code="synthetic_inventory",
            label="Synthetic inventory",
            mcp_config={
                "type": "http",
                "url": url,
                "auth": {"type": "bearer", "param": "token"},
                "headers": {"X-Private": "${connection:preview}"},
            },
        )
        transport = PinnedMcpTransport(url, "127.0.0.1")
        async with httpx.AsyncClient(
            transport=transport, follow_redirects=False, trust_env=False,
            event_hooks={"request": [observe_request]},
        ) as http_client:
            async with build_mcp_client(
                tool, {"token": token, "preview": header_value}, http_client=http_client,
            ) as client:
                tools, truncated = await list_mcp_tools_bounded(client)
            assert not http_client.is_closed
    finally:
        logger.remove(sink)
        await runner.cleanup()

    assert cursors == [None, "page-two"]
    assert closed == ["synthetic-catalogue-session"]
    assert observed_methods.count("POST") >= 2 and "DELETE" in observed_methods
    assert tools[0].input_schema == schema
    assert truncated is (outcome != "complete")
    expected_names = ["lookup", "inspect"]
    if outcome == "tool-limit":
        expected_names = ["lookup", *(f"item_{i}" for i in range(499))]
    elif outcome == "byte-limit":
        expected_names = ["lookup"]
    assert [item.name for item in tools] == expected_names
    assert log_lines and all(token not in line and header_value not in line for line in log_lines)
