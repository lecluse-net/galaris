"""Tests for sanitized MCP endpoint diagnostics."""

import socket
import ssl
from unittest.mock import AsyncMock, MagicMock

import pytest
from aiohttp import web
from mcp.types import ListToolsResult, Tool

from app.services import mcp_diagnostics
from app.services.admin_network import PinnedMcpDiagnosticClient
from app.services.schemas import McpConfig, ServiceMcpTestRequest
from core.native_runtime import RuntimeFeature, runtime_binary


class _PreviewServer:
    async def __aenter__(self) -> "_PreviewServer":
        return self

    async def __aexit__(
        self,
        exc_type: object,
        exc: object,
        traceback: object,
    ) -> None:
        del exc_type, exc, traceback

    async def list_tools_mcp(self, *, cursor: str | None = None) -> ListToolsResult:
        assert cursor is None
        return ListToolsResult(tools=[
            Tool.model_validate({"name": "issues_list", "description": "List issues", "inputSchema": {"type": "object"}}),
            Tool.model_validate({"name": "issues_get", "inputSchema": {"type": "object"}}),
        ])


class _AuthenticationFailureServer(_PreviewServer):
    async def list_tools_mcp(self, *, cursor: str | None = None) -> ListToolsResult:
        assert cursor is None
        raise RuntimeError("HTTP 401 Unauthorized")


@pytest.mark.parametrize(
    ("error", "expected"),
    [
        (RuntimeError("request failed with 401 Unauthorized"), "authentication"),
        (RuntimeError("request failed with 403 Forbidden"), "authorization"),
        (RuntimeError("request failed with 404 Not Found"), "endpoint"),
        (ssl.SSLCertVerificationError("certificate verify failed"), "tls"),
        (socket.gaierror("name resolution failed"), "dns"),
        (TimeoutError(), "timeout"),
        (FileNotFoundError(), "process"),
        (ConnectionRefusedError(), "tcp"),
    ],
)
def test_classify_mcp_exception(error: BaseException, expected: str) -> None:
    assert mcp_diagnostics.classify_mcp_exception(error) == expected


@pytest.mark.asyncio
async def test_probe_reports_dns_tcp_and_tls_details(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    resolve = AsyncMock(return_value=("192.0.2.10", "2001:db8::10"))
    tcp = AsyncMock(return_value=None)
    tls = AsyncMock(return_value=None)
    monkeypatch.setattr(mcp_diagnostics, "_resolve_addresses", resolve)
    monkeypatch.setattr(mcp_diagnostics, "_probe_tcp", tcp)
    monkeypatch.setattr(mcp_diagnostics, "_probe_tls", tls)

    result = await mcp_diagnostics.probe_mcp_endpoint(
        McpConfig(
            type="http",
            url="https://mcp.example.test/service",
        ),
        {},
    )

    assert result.failure_kind is None
    assert [diagnostic.stage for diagnostic in result.diagnostics] == [
        "dns",
        "tcp",
        "tls",
    ]
    assert result.diagnostics[0].values["addresses"] == (
        "192.0.2.10, 2001:db8::10"
    )
    assert result.diagnostics[1].values == {
        "address": "192.0.2.10",
        "port": 443,
    }
    resolve.assert_awaited_once_with("mcp.example.test", 443)
    tcp.assert_awaited_once_with("192.0.2.10", 443)
    tls.assert_awaited_once_with("mcp.example.test", 443)

    result = await mcp_diagnostics.probe_mcp_endpoint(
        McpConfig(type="http", url="https://mcp.example.test/service"), {},
        pinned_address="192.0.2.42",
    )
    assert result.failure_kind is None
    resolve.assert_awaited_once()
    tcp.assert_awaited_with("192.0.2.42", 443)
    tls.assert_awaited_with("mcp.example.test", 443, address="192.0.2.42")


@pytest.mark.asyncio
@pytest.mark.parametrize("outcome", ["catalogue", "truncated", "authentication", "redirect", "borrowed"])
async def test_delegated_diagnostic_discovers_tools_at_the_admitted_address(
    outcome: str, unused_tcp_port: int, monkeypatch: pytest.MonkeyPatch,
) -> None:
    if runtime_binary(RuntimeFeature.MCP_PINNED_DISCOVERY) is None:
        pytest.skip("This image has no pinned Rust MCP discovery runtime")
    for key in ("http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"):
        monkeypatch.delenv(key, raising=False)
        monkeypatch.delenv(key.upper(), raising=False)

    # This hostname has no DNS record. Both preflight and MCP must use the
    # already admitted address while addressing the configured HTTP authority.
    host = f"diagnostic.example.test:{unused_tcp_port}"
    endpoint = f"http://{host}/mcp"
    token = "synthetic-preview-secret"
    events: list[str] = []
    observe_request = AsyncMock()

    async def remote(request: web.Request) -> web.Response:
        assert request.headers["Host"] == host
        assert request.headers["Authorization"] == f"Bearer {token}"
        assert request.headers["Accept-Encoding"] == "identity"
        message = await request.json()
        method = message["method"]
        events.append(method)
        if outcome == "redirect":
            return web.Response(status=307, headers={"Location": "/unexpected"})
        if outcome == "authentication":
            return web.Response(status=401, text=f"Synthetic rejection of {token}")
        envelope = {"jsonrpc": "2.0", "id": message.get("id")}
        if method == "server/discover":
            return web.json_response({**envelope, "error": {"code": -32601, "message": "Method not found"}})
        if method == "initialize":
            return web.json_response(
                {**envelope, "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                                        "serverInfo": {"name": "Synthetic diagnostic", "version": "1"}}},
                headers={"Mcp-Session-Id": "synthetic-preview-session"},
            )
        assert request.headers["Mcp-Protocol-Version"] == "2025-11-25"
        assert request.headers["Mcp-Session-Id"] == "synthetic-preview-session"
        if method == "notifications/initialized":
            return web.Response(status=202)
        assert method == "tools/list"
        cursor = message.get("params", {}).get("cursor")
        if events.count(method) == 1:
            assert cursor is None
            return web.json_response({**envelope, "result": {"tools": [
                {"name": "first", "inputSchema": {"type": "object"}},
            ], "nextCursor": "next"}})
        assert cursor == "next"
        names = [f"entry_{i}" for i in range(500)] if outcome == "truncated" else ["second"]
        return web.json_response({**envelope, "result": {"tools": [
            {"name": name, "inputSchema": {"type": "object"}} for name in names
        ]}})

    async def close(request: web.Request) -> web.Response:
        assert request.headers["Mcp-Session-Id"] == "synthetic-preview-session"
        events.append("close")
        return web.Response(status=204)

    async def no_server_stream(_request: web.Request) -> web.Response:
        return web.Response(status=405)

    def unexpected(*_args, **_kwargs):
        pytest.fail("A pinned native diagnostic must not use a new DNS lookup or SDK client")

    monkeypatch.setattr(mcp_diagnostics, "_resolve_addresses", unexpected)
    if outcome != "borrowed":
        monkeypatch.setattr(mcp_diagnostics, "build_mcp_client", unexpected)
    monkeypatch.setattr(mcp_diagnostics, "_message", AsyncMock(return_value="translated diagnostic"))
    app = web.Application()
    app.router.add_post("/mcp", remote)
    app.router.add_delete("/mcp", close)
    app.router.add_get("/mcp", no_server_stream)
    runner = web.AppRunner(app)
    await runner.setup()
    try:
        await web.TCPSite(runner, "127.0.0.1", unused_tcp_port).start()
        async with PinnedMcpDiagnosticClient(endpoint, "127.0.0.1") as client:
            if outcome == "borrowed":
                client.event_hooks["request"].append(observe_request)
            result = await mcp_diagnostics.diagnose_mcp_connection(ServiceMcpTestRequest(
                code="synthetic", mcp_config={"type": "http", "url": endpoint,
                                              "auth": {"type": "bearer", "param": "token"}},
                params={"token": token},
            ), http_client=client)
            assert not client.is_closed
    finally:
        await runner.cleanup()
    if outcome in {"authentication", "redirect"}:
        assert not result.success and not result.tools
        assert events == ["server/discover"]
        if outcome == "authentication":
            assert result.failure_kind == "authentication"
        assert token not in result.model_dump_json()
    else:
        assert result.success and result.tools[0].name == "first"
        assert events[-5:] == ["initialize", "notifications/initialized", "tools/list", "tools/list", "close"]
        if outcome == "borrowed":
            assert observe_request.await_count >= 5
        else:
            assert events[0] == "server/discover" and len(events) == 6
        assert result.truncated is (outcome == "truncated")
        assert len(result.tools) == (500 if outcome == "truncated" else 2)


@pytest.mark.asyncio
async def test_diagnostic_uses_preview_config_and_ephemeral_params(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    existing_config = {"type": "http", "headers": {"X-Secret": "encrypted"}}
    protect = MagicMock(side_effect=lambda config, *, existing: config)
    build_server = MagicMock(return_value=_PreviewServer())
    monkeypatch.setattr(mcp_diagnostics, "protect_mcp_config", protect)
    monkeypatch.setattr(
        mcp_diagnostics,
        "runtime_mcp_config",
        lambda config: config,
    )
    monkeypatch.setattr(mcp_diagnostics, "build_mcp_client", build_server)
    monkeypatch.setattr(
        mcp_diagnostics,
        "probe_mcp_endpoint",
        AsyncMock(
            return_value=mcp_diagnostics.EndpointProbe(
                diagnostics=(
                    mcp_diagnostics.DiagnosticFact(
                        stage="dns",
                        status="success",
                        message_key="mcp_test_dns_success",
                        values={
                            "host": "preview.example.test",
                            "addresses": "192.0.2.10",
                        },
                        duration_ms=3,
                    ),
                )
            )
        ),
    )
    monkeypatch.setattr(
        mcp_diagnostics,
        "_message",
        AsyncMock(return_value="translated diagnostic"),
    )

    result = await mcp_diagnostics.diagnose_mcp_connection(
        ServiceMcpTestRequest(
            service_id=7,
            code="issue_tracker",
            mcp_config={
                "type": "http",
                "url": "https://preview.example.test/mcp",
                "headers": {"X-Secret": "••••••••"},
            },
            params={"token": "temporary", "unused": None},
        ),
        existing_config=existing_config,
    )

    assert result.success is True
    assert result.failure_kind is None
    assert [diagnostic.stage for diagnostic in result.diagnostics] == [
        "configuration",
        "dns",
        "authentication",
        "protocol",
        "discovery",
    ]
    assert result.diagnostics[1].duration_ms == 3
    assert [tool.name for tool in result.tools] == ["issues_list", "issues_get"]
    protect.assert_called_once()
    assert protect.call_args.kwargs["existing"] is existing_config
    preview_tool, params = build_server.call_args.args
    assert preview_tool.code == "issue_tracker"
    assert preview_tool.mcp is not None
    assert preview_tool.mcp.url == "https://preview.example.test/mcp"
    assert params == {"token": "temporary"}
    assert build_server.call_args.kwargs["http_client"] is None


@pytest.mark.asyncio
async def test_diagnostic_reports_authentication_rejection(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setattr(
        mcp_diagnostics,
        "protect_mcp_config",
        lambda config, **_kwargs: config,
    )
    monkeypatch.setattr(
        mcp_diagnostics,
        "runtime_mcp_config",
        lambda config: config,
    )
    monkeypatch.setattr(
        mcp_diagnostics,
        "build_mcp_client",
        MagicMock(return_value=_AuthenticationFailureServer()),
    )
    monkeypatch.setattr(
        mcp_diagnostics,
        "probe_mcp_endpoint",
        AsyncMock(
            return_value=mcp_diagnostics.EndpointProbe(diagnostics=())
        ),
    )
    monkeypatch.setattr(
        mcp_diagnostics,
        "_message",
        AsyncMock(side_effect=lambda key, **_values: key),
    )

    result = await mcp_diagnostics.diagnose_mcp_connection(
        ServiceMcpTestRequest(
            code="protected_server",
            mcp_config={
                "type": "http",
                "url": "https://mcp.example.test",
                "auth": {"type": "bearer", "param": "token"},
            },
            params={"token": "temporary"},
        )
    )

    assert result.success is False
    assert result.failure_kind == "authentication"
    auth_diagnostic = next(
        diagnostic
        for diagnostic in result.diagnostics
        if diagnostic.stage == "authentication"
    )
    assert auth_diagnostic.status == "error"
    assert auth_diagnostic.message == "mcp_test_auth_rejected"
