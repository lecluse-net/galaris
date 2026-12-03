import asyncio
import builtins
from unittest.mock import AsyncMock
from uuid import uuid4

import pytest
from fastmcp import FastMCP
from fastmcp.tools import ToolResult
from mcp.types import ImageContent, TextContent

from app.services.contracts import (
    EXECUTION_META_KEY, ToolExecutionContext, current_tool_execution, tool_execution,
)
from app.services.execution_evidence import ExecutionEvidenceMiddleware
from app.services.facade import AuthorizationRequired
from app.services.tool_arguments import ToolArgumentsMiddleware


@pytest.fixture(autouse=True)
def forbid_model_sdk(monkeypatch: pytest.MonkeyPatch) -> None:
    original_import = builtins.__import__

    def checked_import(name, *args, **kwargs):
        if name == "pydantic_ai" or name.startswith("pydantic_ai."):
            pytest.fail(f"The mounted MCP client depends on the model SDK: {name}")
        return original_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", checked_import)


@pytest.mark.asyncio
async def test_native_client_preserves_text_structured_and_media_receipts() -> None:
    from app.harness.mcp_toolset import ExecutionEvidenceClient, textual_mcp_result

    server = FastMCP("synthetic execution evidence")
    server.add_middleware(ExecutionEvidenceMiddleware({"probe"}))
    server.add_middleware(ToolArgumentsMiddleware({"probe"}))
    invocations = []

    @server.tool
    async def probe(mode: str) -> ToolResult:
        execution = current_tool_execution()
        assert execution is not None
        invocations.append((mode, execution.operation_id, execution.require_read_only))
        if mode == "error":
            return ToolResult(content="Synthetic source unavailable",
                              structured_content={"code": "SOURCE_UNAVAILABLE"}, is_error=True)
        if mode == "media":
            return ToolResult(content=[ImageContent(type="image", mimeType="image/png", data="eHl6")],
                              structured_content={"mime": "image/png"})
        execution.wait_for_children = True
        return ToolResult(content="Synthetic receipt", structured_content={"receipt": "R1"})

    async with ExecutionEvidenceClient(server) as client:
        structured_context = ToolExecutionContext(uuid4(), "probe", require_read_only=True)
        with tool_execution(structured_context):
            structured = await client.call_tool("probe", {"mode": "structured", "not_in_schema": True})
        receipt = textual_mcp_result(structured)
        assert receipt["result"] == {"receipt": "R1"}
        assert receipt["argument_warning"]["ignored_parameters"] == ["not_in_schema"]
        assert structured_context.wait_for_children
        assert structured.meta[EXECUTION_META_KEY]["operation_id"] == str(structured_context.operation_id)
        assert invocations == [("structured", structured_context.operation_id, True)]

        media = await client.call_tool("probe", {"mode": "media", "not_in_schema": True})
        assert media.structured_content == {"mime": "image/png"}
        assert isinstance(media.content[0], ImageContent)
        assert media.content[0].data == "eHl6"
        assert isinstance(media.content[1], TextContent) and "not_in_schema" in media.content[1].text
        with pytest.raises(RuntimeError, match="textual receipt"):
            textual_mcp_result(media)

        failed = await client.call_tool("probe", {"mode": "error"})
        assert failed.is_error
        assert textual_mcp_result(failed) == {
            "error": "Synthetic source unavailable", "details": {"code": "SOURCE_UNAVAILABLE"},
        }


@pytest.mark.asyncio
async def test_native_client_surfaces_pending_approval_before_invoking_tool(monkeypatch: pytest.MonkeyPatch) -> None:
    from app.harness.mcp_toolset import ExecutionEvidenceClient
    from app.services import mcp_authorization, mcp_loader

    invoked = False

    async def synthesize(ctx: mcp_loader.McpToolContext, value: str) -> str:
        nonlocal invoked
        invoked = True
        return value

    definition = mcp_loader.McpToolDefinition(
        service_code="galaris", name="synthesize", description="Synthetic write",
        required_capabilities=frozenset(), function=synthesize,
    )
    authorization_id = uuid4()
    authorize = AsyncMock(side_effect=AuthorizationRequired(authorization_id, "synthetic continuation"))
    monkeypatch.setattr(mcp_authorization, "authorize_native_call", authorize)
    monkeypatch.setattr("app.agent.effective_capabilities", AsyncMock(return_value=frozenset({"execute"})))
    monkeypatch.setattr(mcp_loader, "list_enabled_native_mcp_definitions", AsyncMock(return_value=(definition,)))
    monkeypatch.setattr(mcp_loader, "context_language", AsyncMock(return_value="en"))

    # A native wrapper converts the decision to protocol metadata before ordinary
    # FastMCP function error handling can treat it as a generic tool failure.
    server = FastMCP("synthetic native write")
    server.add_middleware(ExecutionEvidenceMiddleware({definition.name}))
    server.add_tool(mcp_loader._native_tool_template(definition).bind(mcp_loader.McpToolContext(1, "internal")))

    pending_context = ToolExecutionContext(uuid4(), definition.name)
    async with ExecutionEvidenceClient(server) as client:
        with tool_execution(pending_context), pytest.raises(AuthorizationRequired) as pending:
            await client.call_tool(definition.name, {"value": "No write before approval"})
    assert pending.value.request_id == authorization_id
    assert pending.value.continuation == "synthetic continuation"
    assert pending_context.outcome == "rejected"
    authorize.assert_awaited_once()
    assert not invoked


@pytest.mark.asyncio
async def test_native_client_does_not_acknowledge_interrupted_tool_as_a_result() -> None:
    from app.harness.mcp_toolset import ExecutionEvidenceClient

    server = FastMCP("synthetic interrupted tool")
    server.add_middleware(ExecutionEvidenceMiddleware({"probe"}))
    invocations = []

    @server.tool
    async def probe() -> str:
        execution = current_tool_execution()
        assert execution is not None
        invocations.append(execution.operation_id)
        raise asyncio.CancelledError("Synthetic worker interruption")

    execution = ToolExecutionContext(uuid4(), "probe")
    async with asyncio.timeout(5), ExecutionEvidenceClient(server) as client:
        with tool_execution(execution), pytest.raises(asyncio.CancelledError):
            await client.call_tool("probe", {})
    assert invocations == [execution.operation_id]
    assert execution.outcome == "unknown"
