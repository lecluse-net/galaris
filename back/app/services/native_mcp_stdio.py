"""Use the Rust MCP session for already-approved local stdio Services."""

import asyncio
import os
import signal
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import asynccontextmanager, suppress
from contextvars import ContextVar
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, cast

import anyio
from fastmcp.server.context import Context
from fastmcp.server.dependencies import get_context
from fastmcp.server.providers.proxy import ProxyTool
from fastmcp.server.providers.proxy import _forwardable_request_meta  # pyright: ignore[reportPrivateUsage]
from fastmcp.telemetry import inject_trace_context
from fastmcp.tools.base import ToolResult
from mcp.client.session import DEFAULT_CLIENT_INFO
from mcp.client.stdio import get_default_environment
from mcp.shared._httpx_utils import MCP_DEFAULT_SSE_READ_TIMEOUT
from mcp.types import CallToolRequestParams, ProgressNotificationParams, RequestParamsMeta, Tool
from pydantic import PrivateAttr, TypeAdapter

from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary

from .contracts import ToolPermissionRejectedError
from .native_mcp_http import native_tool_result
from .schemas import McpConfig
from .secrets import resolve_mapping_references

_TOOLS = TypeAdapter(list[Tool])


@dataclass(frozen=True)
class NativeStdioCommand:
    command: str = field(repr=False)
    args: tuple[str, ...] = field(repr=False)
    environment: dict[str, str] = field(repr=False)

    def payload(self) -> dict[str, object]:
        return {
            "command": self.command, "args": list(self.args), "environment": self.environment,
            "client_info": DEFAULT_CLIENT_INFO.model_dump(mode="json", by_alias=True, exclude_none=True),
        }


def resolve_stdio_command(config: McpConfig, params: dict[str, Any]) -> NativeStdioCommand:
    if config.type != "stdio" or not config.command:
        raise ValueError("A configured MCP stdio command is required.")
    return NativeStdioCommand(config.command, tuple(config.args),
        get_default_environment() | resolve_mapping_references(config.env, params))


@dataclass(frozen=True)
class StdioReadAdmission:
    identity: str
    name: str
    current: Callable[[], Awaitable[None]]
    bound: bool = False


stdio_read_admission: ContextVar[StdioReadAdmission | None] = ContextVar("stdio_read_admission", default=None)


@asynccontextmanager
async def _stdio_process(binary: Path, command: str) -> AsyncGenerator[NativeProcess]:
    # The child can launch helpers. Own a separate process group so cancellation,
    # exceptional exit or a server ignoring EOF cannot leave them alive.
    process = await asyncio.create_subprocess_exec(
        str(binary), command,
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
        env={}, limit=16 * 1024 * 1024, start_new_session=True,
    )
    try:
        yield NativeProcess(process, binary)
    finally:
        with suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
        if process.returncode is None:
            with anyio.CancelScope(shield=True):
                await process.communicate()


async def discover_native_stdio_tools(config: McpConfig, params: dict[str, Any]) -> list[Tool] | None:
    binary = runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT)
    if binary is None:
        return None
    command = resolve_stdio_command(config, params)
    async with _stdio_process(binary, "mcp-stdio-discover") as process:
        await process.send(command.payload())
        frame = await process.receive("catalogue", "failed", timeout=22)
        if await process.wait():
            raise RuntimeError("The Rust MCP stdio catalogue process failed.")
    if frame["kind"] == "failed":
        raise RuntimeError(str(frame["reason"]))
    return _TOOLS.validate_python(frame["tools"])


class NativeStdioProxyTool(ProxyTool):
    """Use one Rust session for an existing, currently enabled stdio read."""

    _native_command: Callable[[StdioReadAdmission], Awaitable[NativeStdioCommand]] = PrivateAttr()

    def bind_native_stdio(self, current: Callable[[StdioReadAdmission], Awaitable[NativeStdioCommand]]) -> None:
        self._native_command = current

    async def run(self, arguments: dict[str, Any], context: Context | None = None) -> ToolResult:
        admission = stdio_read_admission.get()
        binary = runtime_binary(RuntimeFeature.MCP_STDIO_TRANSPORT)
        if binary is None or admission is None or admission.name != (self._backend_name or self.name):
            if admission is not None and admission.bound:
                raise ToolPermissionRejectedError("The bound MCP stdio transport is unavailable.")
            return await super().run(arguments, context)
        ctx = context if context is not None else get_context()
        if ctx.input_responses is not None or ctx.request_state is not None:
            if admission.bound:
                raise ToolPermissionRejectedError("A bound MCP stdio read does not accept a continuation.")
            return await super().run(arguments, context)
        await admission.current()
        command = await self._native_command(admission)
        meta = cast(RequestParamsMeta | None, inject_trace_context(_forwardable_request_meta(ctx)))
        params = CallToolRequestParams(name=admission.name, arguments=arguments, _meta=meta)
        timeout = MCP_DEFAULT_SSE_READ_TIMEOUT
        async with _stdio_process(binary, "mcp-stdio-call") as process:
            await process.send({
                **command.payload(),
                "params": params.model_dump(mode="json", by_alias=True, exclude_none=True),
                "read_timeout": timeout,
            })
            frame = await process.receive("ready", "failed", timeout=11)
            if frame["kind"] == "ready":
                try:
                    await admission.current()
                    if await self._native_command(admission) != command:
                        raise ToolPermissionRejectedError("The authorized MCP stdio command changed.")
                except BaseException:
                    with suppress(Exception):
                        await process.send({"kind": "abort"})
                        await process.receive("aborted", timeout=5)
                    raise
                await process.send({"kind": "dispatch"})
                frame = await process.receive("progress", "result", "rpc_error", "failed", timeout=timeout + 6)
            while frame["kind"] == "progress":
                progress = ProgressNotificationParams.model_validate(frame["params"])
                await ctx.report_progress(progress.progress, progress.total, progress.message)
                frame = await process.receive("progress", "result", "rpc_error", "failed", timeout=timeout + 6)
            if await process.wait():
                raise RuntimeError("The Rust MCP stdio invocation process failed.")
        return native_tool_result(self, frame)
