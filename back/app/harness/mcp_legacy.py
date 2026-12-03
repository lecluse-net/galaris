"""Adapt mounted MCP tools for the remaining Pydantic AI agent loops."""

from __future__ import annotations

from typing import Any
from uuid import UUID

from loguru import logger
from pydantic_ai.mcp import MCPToolset

from app.agent.contracts import normalize_tool_name
from .mcp_toolset import ExecutionEvidenceClient, mount_task_mcp_server


def conversation_toolset(agent_id: int, client: ExecutionEvidenceClient) -> Any:
    return MCPToolset(client, id=f"conversation-{agent_id}", max_retries=1, cache_tools=False)


async def build_agent_mcp_toolset(
    agent_id: int,
    *,
    task_id: UUID | None = None,
    eager_tool_names: set[str] | None = None,
    expected_catalog_version: str | None = None,
    resources: dict[str, Any] | None = None,
) -> Any:
    mcp = await mount_task_mcp_server(agent_id, task_id=task_id, resources=resources)
    toolset = MCPToolset(
        ExecutionEvidenceClient(mcp), id=f"agent-mcp-{agent_id}", max_retries=3, cache_tools=False,
    )
    if eager_tool_names is None and not expected_catalog_version:
        return toolset

    # External discovery may wait on the network. The local mount slot and
    # its transaction must already have been released.
    tools = await mcp.list_tools()
    if expected_catalog_version:
        from app.services import catalog_entry_from_definition, catalog_from_entries
        from app.services.facade import observe_catalog_snapshot

        catalog = catalog_from_entries(
            agent_id=agent_id,
            runtime="internal",
            entries=[
                catalog_entry_from_definition(
                    runtime="internal",
                    name=tool.name,
                    description=tool.description,
                    parameters_json_schema=getattr(tool, "parameters", {}),
                )
                for tool in tools
            ],
        )
        missing_count = len((eager_tool_names or set()) - catalog.names)
        matches = catalog.version == expected_catalog_version
        observe_catalog_snapshot(matches=matches, missing_eager_tools=missing_count)
        if not matches:
            logger.warning(
                "Agent {} tool catalog changed between planning ({}) and "
                "execution ({}); {} eager tool(s) are unavailable",
                agent_id,
                expected_catalog_version[:12],
                catalog.version[:12],
                missing_count,
            )
    if eager_tool_names is None:
        return toolset
    deferred_names = sorted(
        tool.name for tool in tools if normalize_tool_name(tool.name) not in eager_tool_names
    )
    return toolset.defer_loading(deferred_names) if deferred_names else toolset
