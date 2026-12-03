"""Stable configuration read port consumed by connection resolution."""

from __future__ import annotations

from .legacy_names import canonical_service_call as canonical_service_call

from typing import TYPE_CHECKING, Any
from uuid import UUID
from collections.abc import Collection
from pydantic import JsonValue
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
)
from .admin_network import diagnostic_client as mcp_http_client
from .metrics import observe_catalog_snapshot as observe_catalog_snapshot
from .management_scope import (
    AdministrationScope as AdministrationScope,
    administration_level as administration_level,
    administration_scope as administration_scope,
    service_administration_scope as service_administration_scope,
)
from .assertions import service_can_edit as service_can_edit
from .service_catalog import (
    ServicePreset as ServicePreset,
    parse_catalog_definition as parse_catalog_definition,
    preset as preset,
    read_catalog as read_catalog,
    register_preset_source as register_preset_source,
    validate_catalog_definitions as validate_catalog_definitions,
)


from .rest_contracts import RestAuth, RestConfig, RestEffectIntent, RestError, RestRequest, RestRequestRejected, RestResponse
from .rest import execute_rest_request, find_rest_effect
from .mcp_loader import (
    MountedAgentMcp as MountedAgentMcp,
    VoiceMcpCatalog as VoiceMcpCatalog,
    list_external_mcp_functions as list_external_mcp_functions,
    mcp_replay_arguments as mcp_replay_arguments,
    prepare_voice_mcp_catalog as prepare_voice_mcp_catalog,
    request_mcp_presentation as request_mcp_presentation,
    voice_mcp_catalog_matches as voice_mcp_catalog_matches,
)
from .task_mcp_receipts import (
    TaskMcpEffect as TaskMcpEffect,
    claim_task_mcp_dispatch as claim_task_mcp_dispatch,
    mcp_acknowledgement as mcp_acknowledgement,
    mcp_effect_confirmation as mcp_effect_confirmation,
    register_task_mcp_effect_probe as register_task_mcp_effect_probe,
    recover_task_mcp_receipt as recover_task_mcp_receipt,
    task_mcp_dispatch_status as task_mcp_dispatch_status,
    verify_task_mcp_effect as verify_task_mcp_effect,
)
from .native_task_effect_evidence import (
    read_committed_conversation_authorization as read_committed_conversation_authorization,
    read_committed_task_authorization as read_committed_task_authorization,
    read_committed_task_dispatch as read_committed_task_dispatch,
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


async def local_task_read_names(
    agent_id: int, task_id: UUID, *, qualified: Collection[str], plan_receipts: bool = False,
) -> tuple[str, ...] | None:
    """Prove the entire legacy Task catalogue fits the qualified local read cohort."""
    from .mcp_loader import active_service_bindings, list_enabled_native_mcp_definitions

    bindings = await active_service_bindings(agent_id)
    if any(service.mcp is not None for _, service in bindings):
        # A nonempty mount can expose tools not listed in a locally cached schema.
        return None
    definitions = await list_enabled_native_mcp_definitions(
        agent_id, runtime="internal", task_id=task_id, _bindings=bindings,
    )
    if any(tool.name not in qualified or tool.effect_policy != "read" or tool.authorization_boundary != "native"
           or (plan_receipts and tool.name != "task_get" and tool.task_read_reuse is None)
           for tool in definitions):
        return None
    return tuple(sorted(tool.name for tool in definitions))


async def task_tool_catalog_is_empty(agent_id: int, task_id: UUID) -> bool:
    """Prove the full legacy Task catalogue is empty without contacting external MCP."""
    return await local_task_read_names(agent_id, task_id, qualified=()) == ()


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
    register_authorization_notification_origin,
    authorization_context_snapshot,
    AuthorizationAction,
    AuthorizationRequired,
    AuthorizationClosed,
    claim_action,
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
    "observe_catalog_snapshot",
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
    "register_authorization_notification_origin",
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


async def has_completed_workflow_tool_receipt(*, request_id: UUID, agent_id: int, task_id: UUID,
                                              tool_name: str, operation_id: UUID) -> bool:
    """Verify a recorded outcome for the exact admitted tool operation without dispatching it."""
    from core.database import get_db
    from .authorization import fingerprint
    from .authorization_models import ActionAuthorization

    row = await get_db().get(ActionAuthorization, request_id, populate_existing=True)
    if row is None or row.status != "completed" or row.encrypted_receipt is None or row.connection_id is None:
        return False
    expected = fingerprint((agent_id, "internal", f"task:{task_id}", str(operation_id),
                            "mcp", "tool", tool_name, row.connection_id))
    return row.operation_key == expected


async def record_recovered_file_creation(agent_id: int, task_id: UUID, receipt: dict[str, object]) -> None:
    from .resource_effects import record_recovered_file_creation as record

    await record(agent_id, task_id, receipt)


async def can_reuse_native_read(
    agent_id: int, task_id: UUID, name: str, arguments: dict[str, Any], operation_id: UUID, *,
    recheck_task_scope: bool = False, plan_receipt: JsonValue = None,
) -> bool:
    """Reauthorize a recorded native read without opening another tool operation."""
    from .task_mcp_receipts import recover_task_mcp_receipt

    if await recover_task_mcp_receipt(agent_id, task_id, name, operation_id) is None:
        return False
    return await _reauthorize_enabled_native_read(
        agent_id, task_id, name, arguments, operation_id, recheck_task_scope=recheck_task_scope, plan_receipt=plan_receipt,
    )


async def _reauthorize_enabled_native_read(
    agent_id: int, task_id: UUID, name: str, arguments: dict[str, Any], operation_id: UUID, *,
    recheck_task_scope: bool, plan_receipt: JsonValue = None,
) -> bool:
    from .authorization import resolve_action_mode
    from .contracts import ToolCallRejectedError
    from .mcp_loader import McpToolContext, list_enabled_native_mcp_definitions
    definitions = await list_enabled_native_mcp_definitions(
        agent_id, runtime="internal", task_id=task_id, allowed_tool_names={name},
    )
    definition = next((tool for tool in definitions if tool.effect_policy == "read"), None)
    if definition is None:
        return False
    ctx = McpToolContext(agent_id=agent_id, runtime="internal", task_id=task_id)
    try:
        action = await bind_native_action(ctx, definition, arguments)
        mode, _ = await resolve_action_mode(action, lock=False)
    except (PermissionError, ToolCallRejectedError):
        return False
    if mode != "enabled":
        return False
    if recheck_task_scope or plan_receipt is not None:
        from app.agent import record_scope_preflight
        from core.database import release_db_transaction

        # The Task port records the current scope in an independent transaction.
        await release_db_transaction()
        decision = await record_scope_preflight(
            task_id, agent_id=agent_id, descriptor=definition.effect_descriptor, tool_name=name,
            arguments=arguments, operation_id=operation_id,
        )
        if decision.decision in {"deny", "clarify"}:
            return False
    if plan_receipt is not None:
        probe = definition.task_read_reuse
        return probe is not None and await probe(ctx, arguments, plan_receipt)
    return True


async def can_reuse_native_task_get(
    agent_id: int, task_id: UUID, operation_id: UUID, arguments: dict[str, Any], *,
    saved_id: str, saved_uri: str,
) -> bool:
    """Reauthorize the exact acknowledged read and its Task, without dispatching it."""
    from app.task.facade import can_reuse_task_get

    return (
        isinstance(selector := arguments.get("task_id"), str)
        and await can_reuse_native_read(
            agent_id, task_id, "task_get", arguments, operation_id, recheck_task_scope=True,
        )
        and await can_reuse_task_get(agent_id, selector, saved_id=saved_id, saved_uri=saved_uri)
    )


async def can_release_legacy_task_get(
    agent_id: int, task_id: UUID, operation_id: UUID, arguments: dict[str, JsonValue], *,
    saved_id: str, saved_uri: str,
) -> bool:
    """Reauthorize only an already verified historical Task read result.

    The v5 SDK read did not issue a separate MCP ACK. The original effect
    and both provider exchanges must already have been verified by the caller.
    """
    from app.task.facade import can_reuse_task_get

    return (
        isinstance(selector := arguments.get("task_id"), str)
        and await _reauthorize_enabled_native_read(
            agent_id, task_id, "task_get", arguments, operation_id, recheck_task_scope=True,
        )
        and await can_reuse_task_get(agent_id, selector, saved_id=saved_id, saved_uri=saved_uri)
    )


async def can_release_legacy_document_read(
    agent_id: int, task_id: UUID, operation_id: UUID, arguments: dict[str, JsonValue], *,
    saved_id: str, saved_uri: str, revision: int, content_sha256: str,
    document_page: dict[str, JsonValue] | None = None,
) -> bool:
    """Reauthorize a verified historical file_read without dispatching the tool again."""
    from app.file_share.facade import authorize_native_document_read_receipt

    try:
        document_id = UUID(saved_id)
    except ValueError:
        return False
    requested_revision = arguments.get("revision", revision)
    pagination = {"offset", "max_chars"}
    allowed_arguments = {"uri", "revision"}
    if document_page is not None:
        offset, limit = arguments.get("offset", 0), arguments.get("max_chars", 20_000)
        if (not pagination & arguments.keys() or type(offset) is not int or type(limit) is not int
                or document_page.get("offset") != offset or document_page.get("max_chars") != limit):
            return False
        allowed_arguments |= pagination
    return (
        saved_uri == f"document://{document_id}" == arguments.get("uri")
        and type(requested_revision) is int and requested_revision == revision
        and arguments.keys() <= allowed_arguments
        and await _reauthorize_enabled_native_read(
            agent_id, task_id, "file_read", arguments, operation_id, recheck_task_scope=True,
        )
        and await authorize_native_document_read_receipt(
            agent_id, document_id, revision, content_sha256, document_page=document_page,
        )
    )


async def require_enabled_conversation_read(
    agent_id: int, name: str, arguments: dict[str, Any], *, resources: dict[str, Any],
) -> None:
    """Reauthorize a native conversation read before reusing its saved receipt."""
    from app.agent import effective_capabilities
    from .mcp_authorization import authorize_native_call
    from .mcp_loader import McpToolContext, list_enabled_native_mcp_definitions

    definitions = await list_enabled_native_mcp_definitions(
        agent_id, runtime="internal", allowed_tool_names={name}, conversation_only=True, resources=resources,
    )
    definition = next((tool for tool in definitions if tool.effect_policy == "read"
                       and tool.authorization_boundary != "prepared"), None)
    capabilities = await effective_capabilities(agent_id, "internal")
    if definition is None or "execute" not in capabilities or not definition.required_capabilities <= capabilities:
        raise PermissionError("The conversation read is no longer authorized.")
    context = McpToolContext(agent_id=agent_id, runtime="internal", resources=resources, conversation_only=True)
    await authorize_native_call(context, definition, arguments, enabled_only=True)


async def recover_authorized_task_file_creation(
    agent_id: int, runtime: str, task_id: UUID, operation_id: UUID,
) -> ResourceMutation | None:
    from .resource_effects import recover_authorized_task_file_creation as recover

    return await recover(agent_id, runtime, task_id, operation_id)


async def execute_workflow_tool(
    *,
    agent_id: int,
    task_id: UUID | None,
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

    if task_id is None:
        raise ValueError("A Service activity requires an admitted execution Task")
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
                    task_id=task_id,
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
            server = await build_agent_mcp(agent_id, runtime="internal", task_id=task_id)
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
