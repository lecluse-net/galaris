"""Stable connection-domain operations used by other modules."""

from collections.abc import Mapping
import httpx2 as httpx

from core.authorize import Privileges


CONNECTION_FUNCTION_READ_PRIVILEGES = [
    Privileges.CONNECTION_ACCESS, Privileges.CONNECTION_EDIT,
    Privileges.PERMISSION_ACCESS, Privileges.PERMISSION_DECIDE, Privileges.PERMISSION_REVOKE,
]


def mcp_oauth_auth(params: Mapping[str, object], server_url: str) -> httpx.Auth | None:
    from .oauth_runtime import mcp_oauth_auth as build_auth
    return build_auth(params, server_url)


async def clear_service_mcp_authorizations(service_id: int) -> None:
    from .oauth_service import clear_service_mcp_authorizations as clear_authorizations
    await clear_authorizations(service_id)

from . import admin_service as administration
from .service_selection import (
    account_emails_for_connections as account_emails_for_connections,
    resolve_service_connection as resolve_service_connection,
    service_codes_for_connections as service_codes_for_connections,
)
from .parameter_resolution import effective_param_value_expression as effective_param_value_expression
from .schemas import EffectiveFunctionState as EffectiveFunctionState

from .connection_service import (
    ActiveConnectionRef as ActiveConnectionRef,
    active_connection_refs as active_connection_refs,
    clear_service_param_values as clear_service_param_values,
    services_with_mcp_oauth_grants as services_with_mcp_oauth_grants,
    count_connections_by_service,
    get_management_scope as get_management_scope,
    get_work_delegation_scope as get_work_delegation_scope,
    tool_connection_options,
    function_state_label,
    get_connection,
    get_connections_by_agent,
    get_disabled_function_names,
    get_disabled_function_names_many,
    get_params_as_dict,
    has_active_tool_connection,
    has_active_service_function,
    has_any_active_tool_connection,
    list_function_states,
    list_management_connections,
    list_service_function_states,
    list_service_tool_policies,
    resolve_function_enabled,
    resolve_function_state,
    stored_function_state,
    project_function_policy,
    validate_param_value,
    validate_params,
    get_connection_by_agent_service,
    get_agent_ids_by_tool,
    get_or_create_connection,
    create_connection,
    set_connection_active,
    delete_connection,
    get_params_for_api,
    set_management_scope,
    set_work_delegation_scope as set_work_delegation_scope,
    set_voice_auto_answer,
    set_params_bulk,
    delete_param,
    set_connection_function_state,
    set_service_function_state,
    resolve_function,
    resolve_function_states_many,
)
from .calendar_oauth import calendar_access_token, invalidate_calendar_token
from .oauth_service import register_oauth_observer

__all__ = [
    "active_connection_refs", "ActiveConnectionRef",
    "count_connections_by_service",
    "register_oauth_observer",
    "calendar_access_token", "invalidate_calendar_token",
    "mcp_oauth_auth", "tool_connection_options",
    "effective_param_value_expression",
    "function_state_label",
    "get_connection",
    "get_connections_by_agent",
    "get_disabled_function_names",
    "get_disabled_function_names_many",
    "get_params_as_dict",
    "has_active_tool_connection",
    "has_active_service_function",
    "has_any_active_tool_connection",
    "list_function_states", "list_management_connections", "CONNECTION_FUNCTION_READ_PRIVILEGES",
    "list_service_function_states",
    "list_service_tool_policies",
    "resolve_function_enabled",
    "resolve_function_state", "stored_function_state",
    "project_function_policy",
    "admin_create", "admin_delete", "admin_get", "admin_set_active", "admin_params_set",
    "admin_param_delete", "admin_function_set", "admin_functions", "admin_list", "admin_tools",
    "admin_require_connection",
]
from .agent_admin_service import (
    create as admin_create, delete as admin_delete, projection as admin_get,
    set_active as admin_set_active, params_set as admin_params_set,
    param_delete as admin_param_delete, function_set as admin_function_set,
    functions as admin_functions, list_connections as admin_list,
    list_tools as admin_tools, require_connection as admin_require_connection,
)

__all__ += [
    "administration", "validate_param_value", "validate_params", "get_connection_by_agent_service",
    "get_agent_ids_by_tool", "get_or_create_connection", "create_connection", "set_connection_active", "delete_connection",
    "get_params_for_api", "set_management_scope", "set_voice_auto_answer", "set_params_bulk", "delete_param", "set_connection_function_state",
    "set_service_function_state", "resolve_function", "resolve_function_states_many",
    "get_work_delegation_scope", "set_work_delegation_scope",
]
