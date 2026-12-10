"""AgentAdmin Harness operations using the existing selection and lifecycle workflows."""

from typing import Any
from uuid import UUID

from app.agent import get_agent_work_blockers
from app.agent.facade import delegated_admin
from app.services import McpToolContext, mcp_tool
from . import service
from .facade import get_admin_harness
from .schemas import EmbeddedDriverCode, HarnessSelectionUpdate


@mcp_tool("agent", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect", name="agent_harness_get", description="Read a managed agent's selected Harness and public execution settings.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_get(ctx: McpToolContext, agent_id: int) -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_get", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        return await get_admin_harness(agent_id)


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_set", description="Select an existing Harness, respecting open WorkItems.", timeout_seconds=660)
async def agent_harness_set(ctx: McpToolContext, agent_id: int, harness_id: UUID) -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_set", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        await service.install(agent_id, HarnessSelectionUpdate(harness_id=harness_id))
        result = await get_admin_harness(agent_id)
        result["operation_status"] = "completed"
        return result


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_reset", description="Select an available embedded Harness by driver code. Omit the code to restore Pydantic AI. The regular Work blockers apply.", timeout_seconds=660, effect_policy="idempotent")
async def agent_harness_reset(ctx: McpToolContext, agent_id: int, driver_code: EmbeddedDriverCode = "internal") -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_reset", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        await service.select_internal(agent_id, driver_code)
        result = await get_admin_harness(agent_id)
        result["operation_status"] = "completed"
        return result


@mcp_tool("agent", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect", name="agent_harness_blockers", description="List WorkItems blocking a Harness change, using full Work URIs. Does not terminate WorkItems.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_blockers(ctx: McpToolContext, agent_id: int) -> dict[str, Any]:
    async with delegated_admin(ctx.agent_id, "agent_harness_blockers", "AGENT_EDIT", "WORK_EDIT") as grant:
        await grant.target(agent_id)
        blockers = await get_agent_work_blockers(agent_id)
        return {"agent_id": agent_id, "active_count": blockers.active_count,
                "active_work_items": [{"uri": f"galaris://work/{t.id}", "label": t.label} for t in blockers.active_work_items],
                "paused_work_items": [{"uri": f"galaris://work/{t.id}", "label": t.label} for t in blockers.paused_work_items]}
