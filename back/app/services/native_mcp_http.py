"""Connect compatible external MCP catalogues and calls to the Rust runtime."""

import os
from collections.abc import Awaitable, Callable
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Literal, cast

import httpx2 as httpx
from fastmcp.server.context import Context
from fastmcp.server.dependencies import get_context
from fastmcp.server.providers.proxy import ProxyTool
from fastmcp.server.providers.proxy import _forwardable_request_meta  # pyright: ignore[reportPrivateUsage]
from fastmcp.telemetry import inject_trace_context
from fastmcp.tools.base import InputRequiredToolResult, ToolResult
from jsonschema import validators  # pyright: ignore[reportMissingTypeStubs]
from mcp import MCPError
from mcp.client.session import DEFAULT_CLIENT_INFO
from mcp.shared._httpx_utils import MCP_DEFAULT_SSE_READ_TIMEOUT, MCP_DEFAULT_TIMEOUT, McpHttpClientFactory
from mcp.shared.inbound import find_invalid_x_mcp_header, mcp_param_headers, x_mcp_header_map
from mcp.types import (
    CallToolRequestParams, CallToolResult, ErrorData, InputRequiredResult,
    ProgressNotificationParams, RequestParamsMeta, Tool,
)
from pydantic import PrivateAttr, TypeAdapter
from referencing import Registry

from core.native_http import NativeHttpTransport
from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .admin_network import McpAddressPin, PinnedMcpDiagnosticClient
from .contracts import ToolPermissionRejectedError
from .mcp_client import McpConnectionOptions, append_bounded_mcp_tools
from .mcp_presentation import MCP_APP_MIME


_HTTP_ENV = frozenset({"http_proxy", "https_proxy", "all_proxy", "ssl_cert_file", "ssl_cert_dir"})
_TOOLS = TypeAdapter(list[Tool])


type McpHttpTransport = Literal["http", "sse"]


@dataclass(frozen=True)
class NativeMcpEndpoint:
    url: str = field(repr=False)
    headers: dict[str, str] = field(repr=False)
    transport: McpHttpTransport = "http"


def _wire_headers(headers: dict[str, str]) -> list[tuple[str, list[int]]]:
    return [(name.decode("ascii"), list(value)) for name, value in httpx.Headers(headers).raw]


def _connection_payload(endpoint: httpx.URL, headers: dict[str, str], mcp_apps: bool) -> dict[str, object]:
    return {
        "url": str(endpoint),
        "headers": _wire_headers(headers),
        "client_info": DEFAULT_CLIENT_INFO.model_dump(mode="json", by_alias=True, exclude_none=True),
        "capabilities": {"extensions": {"io.modelcontextprotocol/ui": {"mimeTypes": [MCP_APP_MIME]}}} if mcp_apps else {},
    }


def _native_endpoint(url: str, feature: RuntimeFeature) -> tuple[Path, httpx.URL] | None:
    # Leave existing proxy and TLS environment configuration with the SDK.
    if any(key.lower() in _HTTP_ENV and value for key, value in os.environ.items()):
        return None
    binary = runtime_binary(feature)
    if binary is None:
        return None
    endpoint = httpx.URL(url)
    if endpoint.scheme not in {"http", "https"} or not endpoint.host or endpoint.userinfo or endpoint.fragment:
        return None
    return binary, endpoint


def native_mcp_http_factory(url: str) -> McpHttpClientFactory | None:
    target = _native_endpoint(url, RuntimeFeature.MCP_HTTP_TRANSPORT)
    if target is None:
        return None
    binary, endpoint = target

    def create(
        headers: dict[str, str] | None = None, timeout: httpx.Timeout | None = None,
        auth: httpx.Auth | None = None, *, follow_redirects: bool = False,
    ) -> httpx.AsyncClient:
        # MCP applies its origin and method redirect policy above the HTTP transport.
        return httpx.AsyncClient(
            headers=headers, auth=auth, follow_redirects=follow_redirects,
            timeout=timeout if timeout is not None else httpx.Timeout(MCP_DEFAULT_TIMEOUT, read=MCP_DEFAULT_SSE_READ_TIMEOUT),
            transport=NativeHttpTransport(binary, endpoint), trust_env=False,
        )

    return create


async def discover_native_mcp_tools(
    url: str, headers: dict[str, str], *, mcp_apps: bool, transport: McpHttpTransport = "http",
) -> list[Tool] | None:
    feature = RuntimeFeature.MCP_SSE_TRANSPORT if transport == "sse" else RuntimeFeature.MCP_TOOL_DISCOVERY
    target = _native_endpoint(url, feature)
    if target is None:
        return None
    result = await _discover_native_tools(*target, headers, mcp_apps=mcp_apps, transport=transport)
    return result[0] if result is not None else None


async def discover_native_voice_tools(connection: NativeMcpEndpoint) -> list[Tool] | None:
    """Prove discovery on the exact native transport of a new Voice admission."""
    is_sse = connection.transport == "sse"
    feature = RuntimeFeature.MCP_SSE_TRANSPORT if is_sse else RuntimeFeature.MCP_TOOL_INVOCATION
    target = _native_endpoint(connection.url, feature)
    if target is None:
        return None
    result = await _discover_native_tools(
        *target, connection.headers, mcp_apps=False, transport=connection.transport, require_modern=not is_sse,
    )
    return result[0] if result is not None and not result[1] else None


async def _discover_native_tools(
    binary: Path, endpoint: httpx.URL, headers: dict[str, str], *, mcp_apps: bool,
    pin: McpAddressPin | None = None, transport: McpHttpTransport = "http", require_modern: bool = False,
) -> tuple[list[Tool], bool] | None:
    async with native_process(binary, "mcp-discover") as process:
        payload = _connection_payload(endpoint, headers, mcp_apps)
        if transport == "sse":
            payload["transport"] = "sse"
        if pin is not None:
            payload["pinned_endpoint"] = asdict(pin)
        await process.send(payload)
        frame = await process.receive("catalogue", "unsupported", "failed", timeout=36)
        if await process.wait():
            raise RuntimeError("The Rust MCP discovery process failed.")
    if frame["kind"] == "unsupported":
        return None
    if frame["kind"] == "failed":
        status = frame.get("status")
        reason = str(frame["reason"])
        raise RuntimeError(f"HTTP {status}: {reason}" if type(status) is int else reason)
    if require_modern and frame["modern"] is not True:
        return None
    tools = _TOOLS.validate_python(frame["tools"])
    if frame["modern"] is True:
        tools = [tool for tool in tools if find_invalid_x_mcp_header(tool.input_schema) is None]
    return tools, frame.get("truncated") is True


@dataclass(frozen=True)
class PinnedMcpDiscovery:
    binary: Path
    endpoint: httpx.URL = field(repr=False)
    headers: dict[str, str] = field(repr=False)
    pin: McpAddressPin

    async def tools(self) -> tuple[list[Tool], bool] | None:
        result = await _discover_native_tools(self.binary, self.endpoint, self.headers, mcp_apps=False, pin=self.pin)
        if result is None:
            return None
        tools, remote_truncated = result
        bounded: list[Tool] = []
        _, truncated = append_bounded_mcp_tools(bounded, tools)
        return bounded, remote_truncated or truncated


def prepare_native_pinned_discovery(
    options: McpConnectionOptions, client: PinnedMcpDiagnosticClient,
) -> PinnedMcpDiscovery | None:
    # Do not bypass any behavior added by the caller to its HTTP client.
    if options.auth is not None or client.auth is not None or client.cookies or any(client.event_hooks.values()):
        return None
    target = _native_endpoint(options.url, RuntimeFeature.MCP_PINNED_DISCOVERY)
    if target is None:
        return None
    binary, endpoint = target
    pin = client.address_pin
    if not pin.matches(str(endpoint)):
        return None
    headers = httpx.Headers(client.headers)
    headers.update(options.headers)
    return PinnedMcpDiscovery(binary, endpoint, dict(headers), pin)


type BoundHttpConnection = Callable[[str], Awaitable[NativeMcpEndpoint | None]]


class NativeProxyTool(ProxyTool):
    """Run bound reads through the native MCP transport."""

    _native_connection: BoundHttpConnection = PrivateAttr()
    _native_guard: Callable[[], Awaitable[None]] = PrivateAttr()
    _native_mcp_apps: bool = PrivateAttr(default=False)
    _native_required: Callable[[], bool] | None = PrivateAttr(default=None)

    def bind_native_connection(
        self, resolve: BoundHttpConnection, guard: Callable[[], Awaitable[None]], *, mcp_apps: bool,
        require_native: Callable[[], bool] | None = None,
    ) -> None:
        self._native_connection = resolve
        self._native_guard = guard
        self._native_mcp_apps = mcp_apps
        self._native_required = require_native

    async def run(self, arguments: dict[str, Any], context: Context | None = None) -> ToolResult:
        name = self._backend_name or self.name
        connection = await self._native_connection(name)
        if connection is not None:
            feature = (RuntimeFeature.MCP_SSE_TRANSPORT if connection.transport == "sse"
                       else RuntimeFeature.MCP_TOOL_INVOCATION)
            target = _native_endpoint(connection.url, feature)
            if target is not None:
                ctx = context if context is not None else get_context()
                result = await self._invoke_native(target, connection, name, arguments, ctx)
                if result is not None:
                    return result
        if self._native_required is not None and self._native_required():
            raise ToolPermissionRejectedError("The admitted MCP read has no usable native SSE transport.")
        return await super().run(arguments, context)

    async def _invoke_native(
        self, target: tuple[Path, httpx.URL], connection: NativeMcpEndpoint,
        name: str, arguments: dict[str, Any], ctx: Context,
    ) -> ToolResult | None:
        binary, endpoint = target
        meta = cast(RequestParamsMeta | None, inject_trace_context(_forwardable_request_meta(ctx)))
        params = CallToolRequestParams(
            name=name, arguments=arguments, _meta=meta,
            input_responses=ctx.input_responses, request_state=ctx.request_state,
        ).model_dump(mode="json", by_alias=True, exclude_none=True)
        is_sse = connection.transport == "sse"
        param_headers = {} if is_sse else mcp_param_headers(x_mcp_header_map(self.parameters), arguments)
        timeout = MCP_DEFAULT_SSE_READ_TIMEOUT
        async with native_process(binary, "mcp-call") as process:
            await process.send({
                **_connection_payload(endpoint, connection.headers, self._native_mcp_apps),
                **({"transport": "sse"} if is_sse else {}),
                "params": params, "param_headers": _wire_headers(param_headers),
                "read_timeout": timeout,
            })
            frame = await process.receive("ready", "unsupported", "failed", timeout=20)
            if frame["kind"] == "ready":
                try:
                    await self._native_guard()
                    if await self._native_connection(name) != connection:
                        raise PermissionError("The authorized external MCP connection changed.")
                except BaseException:
                    if frame.get("legacy_session") is True:
                        # Close the opened session without sending the tool request.
                        # An unavailable remote cleanup must not mask the refusal.
                        try:
                            await process.send({"kind": "abort"})
                            await process.receive("aborted", timeout=3)
                        except Exception:
                            pass
                    raise
                await process.send({"kind": "dispatch"})
                frame = await process.receive("progress", "result", "rpc_error", "failed", timeout=timeout + 35)
            while frame["kind"] == "progress":
                progress = ProgressNotificationParams.model_validate(frame["params"])
                await ctx.report_progress(progress.progress, progress.total, progress.message)
                frame = await process.receive("progress", "result", "rpc_error", "failed", timeout=timeout + 5)
            if await process.wait():
                raise RuntimeError("The Rust MCP invocation process failed.")
        if frame["kind"] == "unsupported":
            return None
        return native_tool_result(self, frame)


def native_tool_result(tool: ProxyTool, frame: dict[str, Any]) -> ToolResult:
    if frame["kind"] == "failed":
        raise RuntimeError(str(frame["reason"]))
    if frame["kind"] == "rpc_error":
        error = ErrorData.model_validate(frame["error"])
        raise MCPError(error.code, error.message, error.data)
    raw: object = frame["result"]
    if isinstance(raw, dict):
        disposition = cast(dict[str, object], raw).get("resultType", "complete")
        if disposition == "input_required":
            return InputRequiredToolResult(InputRequiredResult.model_validate(raw))
        if disposition != "complete":
            raise RuntimeError("The MCP tool returned an unsupported result type.")
    result = CallToolResult.model_validate(raw)
    if tool.output_schema is not None and not result.is_error:
        validator_type = cast(Any, validators).validator_for(tool.output_schema)
        validator_type.check_schema(tool.output_schema)
        if result.structured_content is None and "structured_content" not in result.model_fields_set:
            raise RuntimeError("The MCP tool did not return its declared structured result.")
        validator = validator_type(tool.output_schema, registry=Registry())  # pyright: ignore[reportUnknownArgumentType]
        if not validator.is_valid(result.structured_content):
            raise RuntimeError("The MCP structured result did not match the declared output schema.")
    return ToolResult(content=result.content, structured_content=result.structured_content,
                      meta=result.meta, is_error=result.is_error)
