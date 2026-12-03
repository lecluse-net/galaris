"""Bind native function calls to their concrete live Service connection."""

from __future__ import annotations

from collections.abc import Awaitable, Callable
from typing import Any, TYPE_CHECKING
from uuid import UUID, uuid4

from app.connection import facade as connections
from app.connection import Connection

from .authorization import AuthorizationAction, claim_action, restore_prepared_callback, tool_authorization_configuration
from dataclasses import replace
from .contracts import current_tool_execution, ToolCallRejectedError
from .schemas import Service

if TYPE_CHECKING:
    from .mcp_loader import McpToolContext, McpToolDefinition


def authorization_context_key(task_id: UUID | None, resources: dict[str, Any]) -> str:
    if explicit := resources.get("authorization_context"):
        return str(explicit)
    if task_id:
        return f"task:{task_id}"
    if turn := resources.get("conversation_turn"):
        if session := turn.messaging_context.get("voice_session_id"):
            return f"voice:{session}:round:{turn.round_id}"
        return f"round:{turn.round_id}"
    return f"principal:{resources.get('mcp_principal') or 'internal'}"


async def bind_native_action(ctx: McpToolContext, definition: McpToolDefinition, arguments: dict[str, Any]) -> AuthorizationAction:
    from .mcp_loader import conversation_tool_names, native_service_codes_for_agent_connection
    from .service import get_services_by_ids

    candidates: list[tuple[Connection, Service]] = []
    # Administrative tools are authorized by their own delegation Service.
    requested_connection = None
    if definition.service_code == "rest":
        requested_connection = ctx.resource("source_connection_id")
        if requested_connection is None:
            raise ToolCallRejectedError("The REST Service account must be resolved before authorization")
    elif definition.service_code in {"messenger", "mail", "calendar"}:
        requested_connection = ctx.resource("source_connection_id") or ctx.resource("connection_id")
        turn = ctx.resource("conversation_turn")
        if requested_connection is None and turn is not None:
            requested_connection = turn.messaging_context.get("connection_id")
    active_connections = [connection for connection in await connections.get_connections_by_agent(ctx.agent_id)
                          if connection.active]
    services = await get_services_by_ids({connection.service_id for connection in active_connections})
    for connection in active_connections:
        tool = services.get(connection.service_id)
        if tool is not None and definition.service_code in await native_service_codes_for_agent_connection(tool, connection.id):
            candidates.append((connection, tool))
    if requested_connection is not None:
        candidates = [pair for pair in candidates if pair[0].id == requested_connection]
    if len(candidates) != 1:
        raise ToolCallRejectedError("The exact Service connection for this action must be resolved before authorization")
    connection, tool = candidates[0]
    if ctx.conversation_only and (definition.conversation_policy == "forbidden"
            or definition.name not in conversation_tool_names(
                tool, source="native", editor_tool_surface=ctx.editor_tool_surface,
            )):
        raise ToolCallRejectedError("This tool is not enabled for conversations on the selected Service")
    _, params = await connections.get_params_as_dict(connection.id)
    preflight: dict[str, Any] = {}
    resolved = await connections.resolve_function(connection, definition.name)
    execution = current_tool_execution()
    # A permanent grant changes the function to enabled, but the approved
    # operation must still match the resource snapshot captured before consent.
    resuming = execution is not None and bool(execution.authorization_continuation)
    if definition.authorization_preflight is not None and (resolved["effective_state"] == "ask" or resuming):
        preflight = await definition.authorization_preflight(ctx, arguments)
    if definition.service_code == "rest":
        # Preserve absent vs explicit JSON null in the consent fingerprint.
        arguments = {**arguments, "request": arguments["request"].model_dump(mode="json", exclude_unset=True)}
    action = AuthorizationAction(
        agent_id=ctx.agent_id, runtime=ctx.runtime,
        context_key=authorization_context_key(ctx.task_id, ctx.resources),
        runtime_grant_id=UUID(str(ctx.resource("runtime_grant_id"))) if ctx.resource("runtime_grant_id") else None,
        callback_key=str(execution.operation_id if execution is not None else uuid4()),
        name=definition.name, arguments=arguments,
        configuration={"tool": tool_authorization_configuration(tool), "params": params,
                       "classification": definition.approval, "reason": definition.approval_reason,
                       **({"precondition": preflight} if preflight else {})},
        service_id=connection.service_id, connection_id=connection.id,
        preview=f"{tool.label}: {definition.name}",
        continuation=execution.authorization_continuation if execution else None,
    )
    if execution is not None:
        execution.authorization_context = action.context_key
    if definition.authorization_boundary == "prepared" and action.continuation:
        callback = restore_prepared_callback(action)
        action = replace(action, callback_key=callback)
        if execution is not None:
            execution.operation_id = UUID(callback)
    return action


async def authorize_native_call(ctx: McpToolContext, definition: McpToolDefinition, arguments: dict[str, Any],
                                *, on_dispatch: Callable[[], Awaitable[None]] | None = None,
                                enabled_only: bool = False) -> UUID | None:
    execution = current_tool_execution()
    if execution is not None and execution.reconciliation_read:
        if definition.name != "file_info" or definition.effect_policy != "read":
            raise ToolCallRejectedError("Reconciliation requires a read-only file_info call")
        return await claim_action(await bind_native_action(ctx, definition, arguments), enabled_only=True)
    return await claim_action(await bind_native_action(ctx, definition, arguments),
                              on_dispatch=on_dispatch, enabled_only=enabled_only)
