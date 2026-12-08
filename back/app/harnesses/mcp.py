"""AgentAdmin Harness operations using the existing selection and lifecycle workflows."""

from typing import Any, Annotated
from uuid import UUID
from pydantic import Field

from app.agent import get_agent_work_blockers
from app.agent.facade import delegated_admin
from app.services import McpToolContext, mcp_tool
from . import service, supervision
from .contracts import HarnessAction
from .facade import get_admin_harness
from .schemas import EmbeddedDriverCode, HarnessSelectionUpdate


@mcp_tool("agent", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect", name="agent_harness_get", description="Read a managed agent's selected Harness and public execution settings.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_get(ctx: McpToolContext, agent_id: int) -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_get", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        return await get_admin_harness(agent_id)


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_set", description="Select an existing Harness, respecting open WorkItems and previous runtime cleanup.", timeout_seconds=660)
async def agent_harness_set(ctx: McpToolContext, agent_id: int, harness_id: UUID) -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_set", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        _, cleanup = await service.install(agent_id, HarnessSelectionUpdate(harness_id=harness_id))
        cleaned = True
        if cleanup is not None:
            cleaned = await service.cleanup_runtime(cleanup)
        result = await get_admin_harness(agent_id)
        result["operation_status"] = ("error" if not cleaned or result["lifecycle_status"] == "error"
                                      else "completed" if result["lifecycle_status"] in {"ready", "absent"} else "in_progress")
        return result


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_reset", description="Select an available embedded Harness by driver code. Omit the code to restore Pydantic AI. The regular Work blockers and cleanup apply.", timeout_seconds=660, effect_policy="idempotent")
async def agent_harness_reset(ctx: McpToolContext, agent_id: int, driver_code: EmbeddedDriverCode = "internal") -> dict[str, object]:
    async with delegated_admin(ctx.agent_id, "agent_harness_reset", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        _, cleanup = await service.select_internal(agent_id, driver_code)
        cleaned = True
        if cleanup is not None:
            cleaned = await service.cleanup_runtime(cleanup)
        result = await get_admin_harness(agent_id)
        result["operation_status"] = "completed" if cleaned else "error"
        return result


@mcp_tool("agent", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect", name="agent_harness_status", description="Inspect lifecycle, observed runtime state and available actions.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_status(ctx: McpToolContext, agent_id: int) -> dict[str, Any]:
    async with delegated_admin(ctx.agent_id, "agent_harness_status", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        state = await supervision.status(agent_id)
        result = state.model_dump(mode="json")
        result.pop("last_error", None)
        result["resource_uri"] = f"galaris://agent/{agent_id}"
        return result


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_action", description="Perform an action supported by the current provider and runtime state.", timeout_seconds=660)
async def agent_harness_action(ctx: McpToolContext, agent_id: int, action: HarnessAction) -> dict[str, Any]:
    async with delegated_admin(ctx.agent_id, "agent_harness_action", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        await supervision.validate_action(agent_id, action)
        await service.run_action(agent_id, action)
        return {"agent_id": agent_id, "resource_uri": f"galaris://agent/{agent_id}", "action": action,
                "operation_status": "in_progress" if action == "refresh" else "completed"}


@mcp_tool("agent", approval="ask", approval_reason="Mutation, disclosure, paid processing or execution requires one-action approval", name="agent_harness_logs", description="Read bounded Harness logs, with credentials and host paths redacted.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_logs(ctx: McpToolContext, agent_id: int, lines: Annotated[int, Field(ge=1, le=5000)] = 300) -> dict[str, Any]:
    async with delegated_admin(ctx.agent_id, "agent_harness_logs", "AGENT_EDIT") as grant:
        await grant.target(agent_id)
        from .sanitizer import redact_logs
        result = await supervision.logs(agent_id, lines)
        return {"agent_id": agent_id, "lines": redact_logs(result.lines)}


@mcp_tool("agent", approval="enabled", approval_reason="Governed bounded read or control without a new sensitive effect", name="agent_harness_blockers", description="List WorkItems blocking a Harness change, using full Work URIs. Does not terminate WorkItems.", effect_policy="read", concurrency_policy="safe")
async def agent_harness_blockers(ctx: McpToolContext, agent_id: int) -> dict[str, Any]:
    async with delegated_admin(ctx.agent_id, "agent_harness_blockers", "AGENT_EDIT", "WORK_EDIT") as grant:
        await grant.target(agent_id)
        blockers = await get_agent_work_blockers(agent_id)
        return {"agent_id": agent_id, "active_count": blockers.active_count,
                "active_work_items": [{"uri": f"galaris://work/{t.id}", "label": t.label} for t in blockers.active_work_items],
                "paused_work_items": [{"uri": f"galaris://work/{t.id}", "label": t.label} for t in blockers.paused_work_items]}
