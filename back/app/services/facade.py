"""Stable configuration read port consumed by connection resolution."""

from __future__ import annotations

from .legacy_names import canonical_service_call as canonical_service_call

from typing import TYPE_CHECKING, Any
from uuid import UUID
from collections.abc import Collection
from .schemas import ConnectedExternalService, Service

if TYPE_CHECKING:
    from app.file_share import ResourceMutation
from .runtime_principals import RuntimePrincipal, register_runtime_principal_port
from .mcp_authorization import (
    bind_native_action,
    authorization_context_key as authorization_context_key,
)
from .authorization import authorization_policy as agent_authorization_policy
from .secrets import public_connection_schema as public_connection_schema
from .secrets import resolve_connection_references as resolve_connection_references
from .authorization_views import (
    AuthorizationReview as AuthorizationReview,
    authorization_reviews as authorization_reviews,
    pending_authorization_ids as pending_authorization_ids,
    prepared_authorization_links as prepared_authorization_links,
)
from .admin_network import diagnostic_client as mcp_http_client
from .management_scope import (
    AdministrationScope as AdministrationScope,
    administration_level as administration_level,
    administration_scope as administration_scope,
    service_administration_scope as service_administration_scope,
    work_delegation_scope as work_delegation_scope,
)
from .assertions import service_can_edit as service_can_edit
from .service_catalog import (
    ServicePreset as ServicePreset,
    parse_catalog_definition as parse_catalog_definition,
    preset as preset,
    read_catalog as read_catalog,
    register_preset_source as register_preset_source,
)


from .rest_contracts import RestAuth, RestConfig, RestEffectIntent, RestError, RestRequest, RestRequestRejected, RestResponse
from .rest import execute_rest_request, find_rest_effect
from .mcp_loader import (
    MountedAgentMcp as MountedAgentMcp,
    mcp_replay_arguments as mcp_replay_arguments,
    request_mcp_presentation as request_mcp_presentation,
)
from .work_mcp_receipts import (
    WorkMcpEffect as WorkMcpEffect,
    claim_work_mcp_dispatch as claim_work_mcp_dispatch,
    mcp_acknowledgement as mcp_acknowledgement,
    mcp_effect_confirmation as mcp_effect_confirmation,
    register_work_mcp_effect_probe as register_work_mcp_effect_probe,
    recover_work_mcp_receipt as recover_work_mcp_receipt,
    work_mcp_dispatch_status as work_mcp_dispatch_status,
    verify_work_mcp_effect as verify_work_mcp_effect,
)


async def has_active_admin_function(agent_id: int, function: str) -> bool:
    from app.connection.facade import has_active_service_function

    return await has_active_service_function(agent_id, "agent", function)


async def has_active_native_function(agent_id: int, function: str) -> bool:
    """Verify a built-in function on the Service that owns its MCP declaration."""
    from app.connection.facade import has_active_service_function
    from .mcp_loader import load_mcp_tools

    definitions = [definition for definition in load_mcp_tools() if definition.name == function]
    if len(definitions) != 1:
        return False
    return await has_active_service_function(agent_id, definitions[0].service_code, function)


async def get_service_by_id(service_id: int) -> Service | None:
    from . import service

    return await service.get_service_by_id(service_id)


def is_desktop_mcp_url(url: str | None) -> bool:
    from .desktop_relay import is_desktop_mcp_url as matches_relay

    return matches_relay(url)


async def get_services_by_ids(service_ids: Collection[int]) -> dict[int, Service]:
    from . import service

    return await service.get_services_by_ids(service_ids)


async def connected_external_services(agent_id: int) -> list[ConnectedExternalService]:
    from . import service

    return await service.connected_external_services(agent_id)


async def get_service(code: str) -> Service | None:
    from . import service

    return await service.get_service(code)


async def get_runtime_global_params(
    service_id: int, *, decrypt_passwords: bool = True
) -> tuple[dict[str, Any], set[str]]:
    from . import service

    return await service.get_runtime_global_params(service_id, decrypt_passwords=decrypt_passwords)


from .administration_lock import lock_services, finish_write
from .admin_contracts import AdministrationContext, AdministrationError, HUMAN_ONLY_SERVICE_CODES

from . import admin_service as administration
from .runtime_authorization import (
    issue_runtime_run_grant, issue_deep_runtime_grant,
    resolve_runtime_run_grant,
    close_runtime_run_grant,
    renew_runtime_run_grant,
    revoke_runtime_run_grant,
    runtime_authorizations_ready,
    runtime_dispatch_ready as runtime_dispatch_ready,
)
from .runtime_authorization import (
    register_runtime_authorization_configuration as register_runtime_authorization_configuration,
    register_runtime_dispatch_guard as register_runtime_dispatch_guard,
    register_runtime_authorization_waiter as register_runtime_authorization_waiter,
)
from .authorization import fingerprint as authorization_fingerprint
from .authorization import (
    tool_authorization_configuration as tool_authorization_configuration,
    register_authorization_dispatch_guard as register_authorization_dispatch_guard,
    register_deferred_authorization_guard as register_deferred_authorization_guard,
    continued_deferred_dispatch as continued_deferred_dispatch,
    release_buffered_dispatch as release_buffered_dispatch,
    AuthorizationSuspended as AuthorizationSuspended,
    register_authorization_context_guard,
    authorization_context_snapshot,
    AuthorizationAction,
    AuthorizationRequired,
    AuthorizationClosed,
    claim_action,
    approved_connection as approved_connection,
    current_action_covers,
    authorized_request,
    answer_action,
    finish_action,
    authorization_status,
    AUTHORIZATION_META_KEY,
    register_authorization_waker,
    pending_context_approvals as pending_context_approvals,
    wake_authorization_context,
    current_prepared_authorization,
    claim_prepared_action,
    register_deferred_dispatch,
    claim_deferred_dispatch,
    canonical as canonical_authorization_snapshot,
    authorization_context_pending,
    invalidate_authorization_context,
)

from .deletion import (
    register_service_deletion_cleanup,
    ServiceDeletionSelection,
    AfterServiceDeletion,
)

__all__ = [
    "canonical_service_call",
    "register_service_deletion_cleanup",
    "ServiceDeletionSelection",
    "AfterServiceDeletion",
    "mcp_http_client",
    "resolve_connection_references",
    "RestAuth",
    "RestConfig",
    "RestEffectIntent",
    "RestError",
    "RestRequest",
    "RestRequestRejected",
    "RestResponse",
    "execute_rest_request",
    "find_rest_effect",
    "execute_workflow_tool",
    "has_completed_workflow_tool_receipt",
    "register_runtime_authorization_configuration",
    "register_runtime_dispatch_guard",
    "register_runtime_authorization_waiter",
    "authorization_fingerprint",
    "continued_deferred_dispatch",
    "release_buffered_dispatch",
    "AuthorizationSuspended",
    "register_deferred_authorization_guard",
    "authorized_request",
    "bind_native_action",
    "revoke_runtime_run_grant",
    "RuntimePrincipal",
    "register_runtime_principal_port",
    "agent_authorization_policy",
    "register_authorization_dispatch_guard",
    "register_authorization_context_guard",
    "authorization_context_snapshot",
    "issue_runtime_run_grant",
    "issue_deep_runtime_grant",
    "resolve_runtime_run_grant",
    "close_runtime_run_grant",
    "renew_runtime_run_grant",
    "runtime_authorizations_ready",
    "AuthorizationAction",
    "AuthorizationRequired",
    "AuthorizationClosed",
    "AuthorizationReview",
    "authorization_reviews",
    "pending_authorization_ids",
    "prepared_authorization_links",
    "claim_action",
    "answer_action",
    "finish_action",
    "authorization_status",
    "AUTHORIZATION_META_KEY",
    "register_authorization_waker",
    "wake_authorization_context",
    "current_prepared_authorization",
    "claim_prepared_action",
    "register_deferred_dispatch",
    "claim_deferred_dispatch",
    "canonical_authorization_snapshot",
    "authorization_context_pending",
    "invalidate_authorization_context",
    "current_action_covers",
    "get_service_by_id",
    "is_desktop_mcp_url",
    "get_services_by_ids",
    "connected_external_services",
    "ConnectedExternalService",
    "get_service",
    "get_runtime_global_params",
    "has_active_admin_function",
    "has_active_native_function",
    "administration_level",
    "lock_services",
    "finish_write",
    "AdministrationContext",
    "AdministrationError",
    "HUMAN_ONLY_SERVICE_CODES",
    "administration",
]


async def has_completed_workflow_tool_receipt(*, request_id: UUID, agent_id: int, work_id: UUID,
                                              tool_name: str, operation_id: UUID) -> bool:
    """Verify a recorded outcome for the exact admitted tool operation without dispatching it."""
    from core.database import get_db
    from .authorization import fingerprint
    from .authorization_models import ActionAuthorization

    row = await get_db().get(ActionAuthorization, request_id, populate_existing=True)
    if row is None or row.status != "completed" or row.encrypted_receipt is None or row.connection_id is None:
        return False
    expected = fingerprint((agent_id, "internal", f"work:{work_id}", str(operation_id),
                            "mcp", "tool", tool_name, row.connection_id))
    return row.operation_key == expected


async def record_recovered_file_creation(agent_id: int, work_id: UUID, receipt: dict[str, object]) -> None:
    from .resource_effects import record_recovered_file_creation as record

    await record(agent_id, work_id, receipt)


async def recover_authorized_work_file_creation(
    agent_id: int, runtime: str, work_id: UUID, operation_id: UUID,
) -> ResourceMutation | None:
    from .resource_effects import recover_authorized_work_file_creation as recover

    return await recover(agent_id, runtime, work_id, operation_id)


async def execute_workflow_tool(
    *,
    agent_id: int,
    work_id: UUID | None,
    tool_name: str,
    arguments: dict[str, Any],
    operation_id: UUID,
    continuation: str | None = None,
) -> dict[str, Any]:
    """Declared native operations keep their connection, scope and approval checks."""
    from .mcp_loader import execute_native_mcp_tool, load_mcp_tools, build_agent_mcp
    from .contracts import ToolExecutionContext, tool_execution, EXECUTION_META_KEY
    from .authorization import AUTHORIZATION_META_KEY
    from fastmcp.tools import ToolResult
    from fastmcp import Client
    from pydantic import BaseModel

    if work_id is None:
        raise ValueError("A Service activity requires an admitted execution Work")
    tool_name, arguments = canonical_service_call(tool_name, arguments)
    evidence = ToolExecutionContext(
        operation_id, tool_name, authorization_continuation=continuation
    )
    definition = next((item for item in load_mcp_tools() if item.name == tool_name), None)
    native = definition is not None
    read_only = definition is not None and definition.effect_policy == "read"
    with tool_execution(evidence):
        if native:
            try:
                result = await execute_native_mcp_tool(
                    agent_id,
                    runtime="internal",
                    work_id=work_id,
                    tool_name=tool_name,
                    arguments=arguments,
                )
            except PermissionError:
                if evidence.entered:
                    raise
                return {
                    "status": "rejected",
                    "error": "The Service is not authorized for this agent",
                }
        else:
            # External APIs use their declared MCP connection. Credentials stay
            # inside the shared loader and its live authorization middleware.
            server = await build_agent_mcp(agent_id, runtime="internal", work_id=work_id)
            async with Client(server) as client:
                remote = await client.call_tool(
                    tool_name,
                    arguments,
                    raise_on_error=False,
                    meta={
                        EXECUTION_META_KEY: {"operation_id": str(operation_id)},
                        **(
                            {AUTHORIZATION_META_KEY: {"continuation": continuation}}
                            if continuation
                            else {}
                        ),
                    },
                )
                result = ToolResult(
                    content=remote.content,
                    structured_content=remote.structured_content,
                    is_error=remote.is_error,
                    meta=remote.meta,
                )
    if isinstance(result, ToolResult):
        authorization = (result.meta or {}).get(AUTHORIZATION_META_KEY)
        if authorization:
            return {
                "authorization": authorization,
                "status": "waiting" if authorization.get("status") == "pending" else "rejected",
            }
        if result.is_error:
            if native and (evidence.outcome == "rejected" or read_only):
                return {
                    "status": "rejected",
                    "error": "The Service rejected this activity before dispatch",
                }
            raise ValueError("The Service rejected this activity")
        return {
            "status": "completed",
            "output": result.structured_content
            or {"content": [block.model_dump(mode="json") for block in result.content]},
        }
    if native and (
        evidence.outcome == "rejected" or (read_only and evidence.outcome != "returned")
    ):
        return {"status": "rejected", "error": str(result)}
    if native and evidence.outcome != "returned":
        raise ValueError("Service effect outcome is unknown; reconcile it before retrying")
    if isinstance(result, BaseModel):
        result = result.model_dump(mode="json")
    return {
        "status": "completed",
        "output": result if isinstance(result, dict) else {"value": result},
    }
