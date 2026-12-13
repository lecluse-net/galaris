"""Connection and EAV parameter service."""

from __future__ import annotations

from collections.abc import Collection
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Dict, Optional, List, Tuple, cast, Mapping
from sqlalchemy import CursorResult, Select, delete, exists, func, literal, or_, select, union_all
from sqlalchemy.types import JSON
from sqlalchemy.orm import joinedload

from .models import Connection, ConnectionParam, ConnectionFunctionState, ServiceFunctionState, ConnectionOAuth
from .parameter_resolution import RuntimeConnectionParams
from .schemas import FunctionState, EffectiveFunctionState, CapabilityKind, ConnectionOverview
from app.services.facade import lock_services, finish_write
from core.util import get_encryption_service
from core.database import get_db
from core.i18n import render_prompt, tr


_encryption = get_encryption_service()


def services_with_mcp_oauth_grants() -> Select[tuple[int]]:
    """Identify Services with an existing MCP authorization without reading credentials."""
    return select(Connection.service_id).join(ConnectionOAuth).where(ConnectionOAuth.grant.is_not(None))


async def count_connections_by_service(service_ids: Collection[int]) -> dict[int, int]:
    """Count existing connections, including inactive ones, in one grouped query."""
    if not service_ids:
        return {}
    rows = await get_db().execute(select(Connection.service_id, func.count(Connection.id))
        .where(Connection.service_id.in_(service_ids)).group_by(Connection.service_id))
    return {service_id: count for service_id, count in rows}


async def permission_connection_options(
    *, agent_ids: Collection[int] | None, skip: int, limit: int,
) -> list["PermissionConnectionOption"]:
    from app.agent import Agent
    from app.services import ServiceModel
    from app.services.facade import service_can_edit
    from .schemas import PermissionConnectionOption

    statement = select(Connection, ServiceModel.code, ServiceModel.label, ServiceModel.can_disable, ServiceModel.icon).join(
        ServiceModel, ServiceModel.id == Connection.service_id
    ).join(Agent, Agent.id == Connection.agent_id).where(
        Connection.active.is_(True)
    ).order_by(Connection.id).offset(skip).limit(limit)
    if agent_ids is not None:
        statement = statement.where(Connection.agent_id.in_(agent_ids))
    rows = (await get_db().execute(statement)).all()
    return [PermissionConnectionOption(id=connection.id, agent_id=connection.agent_id,
        service_id=connection.service_id, active=connection.active, service_code=code, service_label=label,
        service_can_edit=can_disable and service_can_edit(code), service_can_disable=can_disable, service_icon=icon)
        for connection, code, label, can_disable, icon in rows]

if TYPE_CHECKING:
    from app.services import Service
    from .schemas import PermissionConnectionOption


async def _get_tool_schema(service_id: int) -> Optional[Dict[str, Any]]:
    """Return a tool's connection schema from the database."""
    from app.services import facade as service
    return _tool_schema(await service.get_service_by_id(service_id))


def _tool_schema(tool: Service | None) -> Optional[Dict[str, Any]]:
    if not tool or not tool.connection:
        return None
    return {
        "properties": {
            name: {"type": param.type}
            for name, param in tool.connection.params.items()
        }
    }


def _is_password_field(param_name: str, tool_schema: Optional[Dict[str, Any]]) -> bool:
    if not tool_schema:
        return False
    return tool_schema.get("properties", {}).get(param_name, {}).get("type") == "password"


def _is_secret_value(name: str, value: object, schema: dict[str, Any] | None) -> bool:
    return _is_password_field(name, schema) or isinstance(value, str) and _encryption.is_encrypted(value)


async def clear_service_param_values(service_id: int, names: Collection[str]) -> None:
    if names:
        await get_db().execute(delete(ConnectionParam).where(
            ConnectionParam.connection_id.in_(select(Connection.id).where(Connection.service_id == service_id)),
            ConnectionParam.param_name.in_(names),
        ))


def _encrypt_if_needed(
    param_name: str,
    param_value: Optional[str],
    tool_schema: Optional[Dict[str, Any]]
) -> Optional[str]:
    if not param_value or not _is_password_field(param_name, tool_schema):
        return param_value
    if _encryption.is_encrypted(param_value):
        return param_value
    return _encryption.encrypt(param_value)


def _decrypt_if_needed(
    param_name: str,
    param_value: Optional[str],
    tool_schema: Optional[Dict[str, Any]]
) -> Optional[str]:
    if not param_value or not _is_password_field(param_name, tool_schema):
        return param_value
    if not _encryption.is_encrypted(param_value):
        return param_value
    return _encryption.decrypt(param_value)


# ==========================================================================
# Parent connection records.
# ==========================================================================

async def list_management_connections(
    *, agent_ids: frozenset[int] | None, service_id: int | None = None,
    agent_id: int | None = None, active_only: bool = False,
    skip: int = 0, limit: int = 50, after_id: int | None = None,
) -> list[Connection]:
    from app.agent import Agent

    # Involve the history-aware entity: connections themselves have no history.
    query = select(Connection).join(Agent, Agent.id == Connection.agent_id)
    if agent_ids is not None:
        query = query.where(Connection.agent_id.in_(agent_ids))
    if service_id is not None:
        query = query.where(Connection.service_id == service_id)
    if agent_id is not None:
        query = query.where(Connection.agent_id == agent_id)
    if active_only:
        query = query.where(Connection.active.is_(True))
    if after_id is not None:
        query = query.where(Connection.id > after_id)
    return list((await get_db().scalars(query.order_by(Connection.id).offset(skip).limit(limit))).all())


async def connection_overviews(
    connections: Collection[Connection], *, managed_agent_ids: Collection[int] | None = None,
) -> list[ConnectionOverview]:
    """Read parameters and schemas only for the connections the caller manages."""
    from app.services.facade import get_services_by_ids

    services_by_connection = {
        connection.id: connection.service_id for connection in connections
        if managed_agent_ids is None or connection.agent_id in managed_agent_ids
    }
    values: dict[int, dict[str, Any]] = {connection_id: {} for connection_id in services_by_connection}
    configured: dict[int, list[str]] = {connection_id: [] for connection_id in services_by_connection}
    if services_by_connection:
        tools = await get_services_by_ids(set(services_by_connection.values()))
        schemas = {service_id: _tool_schema(tool) for service_id, tool in tools.items()}
        params = await get_db().scalars(select(ConnectionParam).where(
            ConnectionParam.connection_id.in_(services_by_connection.keys()),
        ).execution_options(populate_existing=True))
        for param in params:
            secret = _is_secret_value(param.param_name, param.param_value, schemas.get(services_by_connection[param.connection_id]))
            values[param.connection_id][param.param_name] = None if secret else param.param_value
            if secret and param.param_value:
                configured[param.connection_id].append(param.param_name)
    return [ConnectionOverview(id=connection.id, service_id=connection.service_id,
        agent_id=connection.agent_id, active=connection.active, managed=connection.id in services_by_connection,
        params=values.get(connection.id, {}), configured_params=sorted(configured.get(connection.id, [])))
        for connection in connections]


async def service_can_disable(service_id: int) -> bool:
    from app.services import facade as service

    tool = await service.get_service_by_id(service_id)
    return tool is None or tool.can_disable


async def require_editable_tool(service_id: int) -> None:
    await lock_services([service_id], db=get_db())
    if not await service_can_disable(service_id):
        raise ValueError(await tr("services.errors.system_read_only"))


async def require_editable_connection(connection_id: int) -> None:
    connection = await get_connection(connection_id)
    if connection is not None:
        await require_editable_tool(connection.service_id)


async def require_editable_connection_params(connection_id: int, names: Collection[str]) -> None:
    from app.services.contracts import CHAT_CHANNEL_PARAM, MANAGEMENT_SCOPE_PARAM
    from app.services.facade import get_service_by_id

    connection = await get_connection(connection_id)
    if connection is None:
        return
    await lock_services([connection.service_id], db=get_db())
    tool = await get_service_by_id(connection.service_id)
    if tool is not None and not tool.can_disable and (
        tool.code != "chat" or set(names) - {CHAT_CHANNEL_PARAM, MANAGEMENT_SCOPE_PARAM}
    ):
        raise ValueError(await tr("services.errors.system_read_only"))

async def get_or_create_connection(service_id: int, agent_id: int, *, active: bool = True, commit: bool = True) -> Connection:
    await lock_services([service_id], db=get_db())
    db = get_db()
    result = await db.execute(
        select(Connection).where(
            Connection.service_id == service_id,
            Connection.agent_id == agent_id
        ).execution_options(populate_existing=True)
    )
    connection = result.scalar_one_or_none()
    if connection:
        return connection
    new_connection = Connection(service_id=service_id, agent_id=agent_id, active=active)
    db.add(new_connection)
    await finish_write(commit=commit, db=get_db())
    await db.refresh(new_connection)
    return new_connection


async def create_connection(service_id: int, agent_id: int, *, active: bool = True, commit: bool = True) -> Connection:
    """Create a distinct Mail account, preserving singleton behavior for other Tools."""
    from app.services.facade import get_service_by_id

    await lock_services([service_id], db=get_db())
    tool = await get_service_by_id(service_id)
    if tool is None:
        raise ValueError("Service not found")
    multiple = tool.mail is not None
    if not multiple and await get_connection_by_agent_service(service_id, agent_id) is not None:
        raise ValueError("A connection already exists for this agent and Service")
    connection = Connection(service_id=service_id, agent_id=agent_id, active=active, singleton_key=None if multiple else 0)
    get_db().add(connection)
    await finish_write(commit=commit, db=get_db())
    await get_db().refresh(connection)
    return connection


async def get_connection(connection_id: int) -> Optional[Connection]:
    db = get_db()
    result = await db.execute(
        select(Connection).where(Connection.id == connection_id).execution_options(populate_existing=True)
    )
    return result.scalar_one_or_none()


async def get_connection_by_agent_service(
    service_id: int,
    agent_id: int
) -> Optional[Connection]:
    db = get_db()
    result = await db.execute(
        select(Connection).where(
            Connection.service_id == service_id,
            Connection.agent_id == agent_id
        )
    )
    rows = result.scalars().all()
    if len(rows) > 1:
        raise ValueError("Multiple accounts exist; select an exact connection_id")
    return rows[0] if rows else None


async def has_active_tool_connection(
    agent_id: int,
    service_code: str,
    *,
    connection_id: int | None = None,
) -> bool:
    """Return whether an agent has an active connection to a tool.

    ``connection_id`` lets listeners revalidate the exact connection that started them. Deleted,
    reassigned, or disabled connections immediately become unavailable.
    """
    from app.services import ServiceModel

    db = get_db()
    query = (
        select(Connection.id)
        .join(ServiceModel, ServiceModel.id == Connection.service_id)
        .where(
            Connection.agent_id == agent_id,
            Connection.active.is_(True),
            ServiceModel.code == service_code,
        )
        .limit(1)
    )
    if connection_id is not None:
        query = query.where(Connection.id == connection_id)
    result = await db.execute(query)
    return result.scalar_one_or_none() is not None


async def get_management_scope(
    agent_id: int, service_code: str | None = None, *,
    connection_id: int | None = None, default: str | None = None,
) -> str:
    """Read local scope from a live connection; never inherit global parameters."""
    from app.services.contracts import MANAGEMENT_SCOPE_PARAM

    return await _read_local_scope(agent_id, MANAGEMENT_SCOPE_PARAM, service_code, connection_id, default, inactive="usage")


async def get_work_delegation_scope(agent_id: int, *, connection_id: int | None = None) -> str:
    """Read the targets an agent can assign Work to, independently of Work management."""
    from app.services.contracts import (DEFAULT_WORK_DELEGATION_SCOPE, WORK_DELEGATION_SCOPE_OPTIONS,
                                        WORK_DELEGATION_SCOPE_PARAM)

    scope = await _read_local_scope(agent_id, WORK_DELEGATION_SCOPE_PARAM, "work", connection_id,
                                    DEFAULT_WORK_DELEGATION_SCOPE, inactive="personal")
    return scope if scope in WORK_DELEGATION_SCOPE_OPTIONS else "personal"


async def _read_local_scope(
    agent_id: int, param_name: str, service_code: str | None, connection_id: int | None,
    default: str | None, *, inactive: str,
) -> str:
    from app.services import ServiceModel
    from app.services.contracts import default_management_scope
    if service_code is None and connection_id is None:
        raise ValueError("An exact connection or Service code is required")
    query = select(Connection.id, ServiceModel.code, ConnectionParam.param_value).select_from(Connection)
    query = (query
        .join(ServiceModel, ServiceModel.id == Connection.service_id)
        .outerjoin(ConnectionParam, (ConnectionParam.connection_id == Connection.id)
                   & (ConnectionParam.param_name == param_name))
        .where(Connection.agent_id == agent_id, Connection.active.is_(True)))
    if service_code is not None:
        query = query.where(ServiceModel.code == service_code)
    if connection_id is not None:
        query = query.where(Connection.id == connection_id)
    row = (await get_db().execute(query)).one_or_none()
    if row is None:
        return inactive
    if row.param_value is not None:
        return row.param_value
    return default if default is not None else default_management_scope(row.code)


async def has_active_service_function(agent_id: int, service_code: str, function_name: str) -> bool:
    """Check live authorization for a registered native function on the named Service."""
    from app.services import ServiceModel, load_mcp_tools, native_service_codes_for_service

    owners = {definition.service_code for definition in load_mcp_tools() if definition.name == function_name}
    if not owners:
        return False
    rows = (await get_db().execute(
        select(Connection, ServiceModel).join(ServiceModel, ServiceModel.id == Connection.service_id).where(
            Connection.agent_id == agent_id, Connection.active.is_(True), ServiceModel.code == service_code,
        )
    )).all()
    for connection, service in rows:
        if owners.isdisjoint(native_service_codes_for_service(service)):
            continue
        policy = await resolve_function(connection, function_name)
        if policy["effective_state"] == "enabled":
            return True
        if policy["effective_state"] == "ask":
            from app.services.facade import current_action_covers
            if await current_action_covers(agent_id, connection.id, function_name):
                return True
    return False


async def has_any_active_tool_connection(
    service_code: str,
    *,
    protocol: bool = False,
    agent_ids: Collection[int] | None = None,
) -> bool:
    """Return whether at least one agent has an active connection to a tool."""
    from app.services import ServiceModel

    query = (
        select(Connection.id)
        .join(ServiceModel, ServiceModel.id == Connection.service_id)
        .where(
            Connection.active.is_(True),
            ((ServiceModel.mail_config.is_not(None) & (ServiceModel.mail_config != JSON.NULL)) if service_code == "mail"
             else (ServiceModel.calendar_config.is_not(None) & (ServiceModel.calendar_config != JSON.NULL)))
            if protocol else ServiceModel.code == service_code,
        )
        .limit(1)
    )
    if agent_ids is not None:
        query = query.where(Connection.agent_id.in_(agent_ids))
    result = await get_db().execute(query)
    return result.scalar_one_or_none() is not None


async def set_connection_active(connection_id: int, active: bool, *, commit: bool = True) -> Optional[Connection]:
    await require_editable_connection(connection_id)
    db = get_db()
    connection = await get_connection(connection_id)
    if not connection:
        return None
    connection.active = active
    await finish_write(commit=commit, db=get_db())
    await db.refresh(connection)
    return connection


async def delete_connection(connection_id: int, *, commit: bool = True) -> bool:
    await require_editable_connection(connection_id)
    db = get_db()
    connection = await get_connection(connection_id)
    if not connection:
        return False
    await db.delete(connection)
    await finish_write(commit=commit, db=get_db())
    return True


# ==========================================================================
# EAV parameters.
# ==========================================================================

async def _get_local_params_as_dict(
    connection: "int | Connection",
    decrypt_passwords: bool = True
) -> Tuple[Optional[Connection], Dict[str, Any]]:
    if isinstance(connection, int):
        connection_obj = await get_connection(connection)
        if not connection_obj:
            return None, {}
    else:
        connection_obj = connection

    # Never access ``connection_obj.params`` here: the relationship is lazy by
    # default and implicit I/O raises MissingGreenlet under SQLAlchemy async.
    db = get_db()
    result = await db.execute(
        select(ConnectionOAuth.grant.is_not(None), ConnectionParam)
        .select_from(Connection)
        .outerjoin(ConnectionOAuth, ConnectionOAuth.connection_id == Connection.id)
        .outerjoin(ConnectionParam, ConnectionParam.connection_id == Connection.id)
        .where(Connection.id == connection_obj.id)
        .execution_options(populate_existing=True)
    )
    rows = result.all()

    tool_schema = await _get_tool_schema(connection_obj.service_id) if decrypt_passwords else None

    result_dict: Dict[str, Any] = {}
    for _, param in rows:
        if param is None:
            continue
        value = param.param_value
        if decrypt_passwords and value:
            value = _decrypt_if_needed(param.param_name, value, tool_schema)
        result_dict[param.param_name] = value

    return connection_obj, RuntimeConnectionParams(result_dict, connection_obj.id,
        oauth_enabled=bool(rows and rows[0][0]))


async def merge_with_global_params(
    service_id: int,
    local_params: Dict[str, Any],
    *,
    decrypt_passwords: bool = True,
) -> Dict[str, Any]:
    """Apply the common Service inheritance rule to an arbitrary local parameter mapping."""

    from app.services import facade as service

    global_params, forced = await service.get_runtime_global_params(
        service_id,
        decrypt_passwords=decrypt_passwords,
    )
    resolved = dict(global_params)
    for name, value in local_params.items():
        if name in forced or value in (None, ""):
            continue
        resolved[name] = value
    return resolved


async def get_params_as_dict(
    connection: "int | Connection",
    decrypt_passwords: bool = True,
) -> Tuple[Optional[Connection], Dict[str, Any]]:
    """Return effective parameters: local override, then global Service value."""

    connection_obj, local_params = await _get_local_params_as_dict(
        connection,
        decrypt_passwords=decrypt_passwords,
    )
    if connection_obj is None:
        return None, {}
    params = await merge_with_global_params(
        connection_obj.service_id,
        local_params,
        decrypt_passwords=decrypt_passwords,
    )
    oauth_enabled = isinstance(local_params, RuntimeConnectionParams) and local_params.oauth_enabled
    return connection_obj, RuntimeConnectionParams(params, connection_obj.id, oauth_enabled=oauth_enabled)


async def get_params_for_api(
    connection: "int | Connection",
) -> Tuple[Optional[Connection], Dict[str, Any], List[str]]:
    """Return connection parameters without ever exposing password values."""
    connection_obj, params = await _get_local_params_as_dict(
        connection,
        decrypt_passwords=False,
    )
    if connection_obj is None:
        return None, {}, []
    tool_schema = await _get_tool_schema(connection_obj.service_id)
    configured: List[str] = []
    safe: Dict[str, Any] = {}
    for name, value in params.items():
        if _is_secret_value(name, value, tool_schema):
            safe[name] = None
            if value:
                configured.append(name)
        else:
            safe[name] = value
    return connection_obj, safe, sorted(configured)


async def redact_param(param: ConnectionParam) -> ConnectionParam:
    """Clear a password value before serializing an EAV row to the API."""
    connection = await get_connection(param.connection_id)
    if connection is None:
        return param
    tool_schema = await _get_tool_schema(connection.service_id)
    if not _is_secret_value(param.param_name, param.param_value, tool_schema):
        return param
    return ConnectionParam(
        id=param.id,
        connection_id=param.connection_id,
        param_name=param.param_name,
        param_value=None,
    )


async def redact_params(params: Collection[ConnectionParam]) -> List[ConnectionParam]:
    """Resolve each connection and Service once for a whole API response."""
    if not params:
        return []
    from app.services.facade import get_services_by_ids

    rows = (await get_db().execute(select(Connection.id, Connection.service_id).where(
        Connection.id.in_({param.connection_id for param in params}),
    ))).all()
    service_ids = {identity: service_id for identity, service_id in rows}
    tools = await get_services_by_ids(set(service_ids.values()))
    schemas = {service_id: _tool_schema(tool) for service_id, tool in tools.items()}
    return [
        ConnectionParam(id=param.id, connection_id=param.connection_id,
                        param_name=param.param_name, param_value=None)
        if _is_secret_value(param.param_name, param.param_value, schemas.get(service_ids.get(param.connection_id, -1)))
        else param
        for param in params
    ]


async def find_agents_by_param(
    service_id: int,
    param_name: str,
    param_value: str
) -> List[int]:
    connections = await get_connections_by_param(
        service_id=service_id,
        param_name=param_name,
        param_value=param_value,
    )
    return [connection.agent_id for connection in connections]


async def get_connections_by_param(
    service_id: int,
    param_name: str,
    param_value: str
) -> List[Connection]:
    """Find connections whose effective value matches, including inherited globals."""

    from app.services import facade as service

    global_params, forced = await service.get_runtime_global_params(service_id)
    global_matches = global_params.get(param_name) == param_value
    if param_name in forced:
        if not global_matches:
            return []
        predicate = Connection.service_id == service_id
    else:
        local_match = exists(
            select(ConnectionParam.id).where(
                ConnectionParam.connection_id == Connection.id,
                ConnectionParam.param_name == param_name,
                ConnectionParam.param_value == param_value,
            )
        )
        if global_matches:
            local_override = exists(
                select(ConnectionParam.id).where(
                    ConnectionParam.connection_id == Connection.id,
                    ConnectionParam.param_name == param_name,
                    ConnectionParam.param_value.is_not(None),
                    ConnectionParam.param_value != "",
                )
            )
            value_matches = or_(local_match, ~local_override)
        else:
            value_matches = local_match
        predicate = (Connection.service_id == service_id) & value_matches

    db = get_db()
    result = await db.execute(
        select(Connection).where(predicate)
    )
    return list(result.scalars().all())


async def set_management_scope(
    connection_id: int, value: str | None, *, authorized: bool = False, commit: bool = True,
) -> None:
    """Delegate only the declared local scope, including on mandatory services."""
    from app.services.contracts import MANAGEMENT_SCOPE_PARAM

    await _set_local_scope(connection_id, MANAGEMENT_SCOPE_PARAM, value, authorized=authorized, commit=commit)


async def set_work_delegation_scope(
    connection_id: int, value: str | None, *, authorized: bool = False, commit: bool = True,
) -> None:
    from app.services.contracts import WORK_DELEGATION_SCOPE_PARAM

    await _set_local_scope(connection_id, WORK_DELEGATION_SCOPE_PARAM, value, authorized=authorized, commit=commit)


async def _set_local_scope(
    connection_id: int, param_name: str, value: str | None, *, authorized: bool, commit: bool,
) -> None:
    _require_scope_write({param_name: value}, authorized)
    connection = await get_connection(connection_id)
    if connection is None:
        raise ValueError("Connection not found")
    await lock_services([connection.service_id], db=get_db())
    connection = await get_connection(connection_id)
    if connection is None or not connection.active:
        raise ValueError("Active connection required")
    tool = await _validated_tool_params(connection.service_id, {param_name: value})
    definition = tool.connection.params[param_name]
    if not definition.options:
        raise ValueError("Management scope requires declared choices")
    if value == "":
        raise ValueError("Choose a scope or reset to its default")
    await _write_local_parameter(connection_id, param_name, value, commit=commit)


async def set_voice_auto_answer(connection_id: int, enabled: bool, *, commit: bool = True) -> None:
    from app.services.contracts import VOICE_AUTO_ANSWER_PARAM
    from app.services.facade import get_service_by_id

    connection = await get_connection(connection_id)
    if connection is None:
        raise ValueError("Connection not found")
    await lock_services([connection.service_id], db=get_db())
    tool = await get_service_by_id(connection.service_id)
    if tool is None or tool.code != "chat":
        raise ValueError("Voice auto-answer requires a Chat connection")
    await _write_local_parameter(connection_id, VOICE_AUTO_ANSWER_PARAM, "true" if enabled else "false", commit=commit)


async def _write_local_parameter(connection_id: int, name: str, value: str | None, *, commit: bool) -> None:
    row = await get_db().scalar(select(ConnectionParam).where(
        ConnectionParam.connection_id == connection_id,
        ConnectionParam.param_name == name,
    ))
    if row is None:
        get_db().add(ConnectionParam(connection_id=connection_id, param_name=name, param_value=value))
    else:
        row.param_value = value
    await finish_write(commit=commit, db=get_db())


async def set_param(
    connection_id: int,
    param_name: str,
    param_value: Optional[str],
    *, commit: bool = True, scope_edit_authorized: bool = False,
) -> ConnectionParam:
    _require_scope_write({param_name: param_value}, scope_edit_authorized)
    await require_editable_connection_params(connection_id, [param_name])
    db = get_db()
    connection = await get_connection(connection_id)
    if not connection:
        raise ValueError(
            render_prompt(
                await tr("connection_api.errors.not_found_by_id"),
                connection_id=connection_id,
            )
        )

    await lock_services([connection.service_id], db=db)
    await validate_params(connection.service_id, {param_name: param_value})

    from app.services import facade as service

    _, forced = await service.get_runtime_global_params(
        connection.service_id,
        decrypt_passwords=False,
    )
    if param_name in forced and param_value not in (None, ""):
        raise ValueError(f"Connection parameter {param_name} is imposed globally")

    tool_schema = await _get_tool_schema(connection.service_id)

    result = await db.execute(
        select(ConnectionParam).where(
            ConnectionParam.connection_id == connection_id,
            ConnectionParam.param_name == param_name
        )
    )
    existing = result.scalar_one_or_none()
    from core.util import SECRET_MASK

    if param_value == SECRET_MASK and _is_password_field(param_name, tool_schema):
        if existing is None or not existing.param_value:
            raise ValueError("A masked value requires an existing secret")
        encrypted_value = existing.param_value
    else:
        encrypted_value = _encrypt_if_needed(param_name, param_value, tool_schema)

    if existing:
        existing.param_value = encrypted_value
        await finish_write(commit=commit, db=get_db())
        await db.refresh(existing)
        return existing

    new_param = ConnectionParam(
        connection_id=connection_id,
        param_name=param_name,
        param_value=encrypted_value
    )
    db.add(new_param)
    await finish_write(commit=commit, db=get_db())
    await db.refresh(new_param)
    return new_param


async def set_params_bulk(
    connection_id: int,
    params: Dict[str, Optional[str]],
    *, commit: bool = True, scope_edit_authorized: bool = False,
) -> List[ConnectionParam]:
    _require_scope_write(params, scope_edit_authorized)
    await require_editable_connection_params(connection_id, params.keys())
    connection = await get_connection(connection_id)
    if connection is None:
        raise ValueError("Connection not found")
    await lock_services([connection.service_id])
    tool = await _validated_tool_params(connection.service_id, params)
    schema = _tool_schema(tool)
    existing: Dict[str, ConnectionParam] = {}
    names = list(params)
    for offset in range(0, len(names), 500):
        rows = (await get_db().scalars(
            select(ConnectionParam).where(
                ConnectionParam.connection_id == connection_id,
                ConnectionParam.param_name.in_(names[offset:offset + 500]),
            ).execution_options(populate_existing=True)
        )).all()
        existing.update((row.param_name, row) for row in rows)
    from core.util import SECRET_MASK

    # Prepare the complete batch before changing tracked rows: a missing masked
    # secret must not leave earlier values dirty in the caller's transaction.
    values: Dict[str, Optional[str]] = {}
    for name, value in params.items():
        if value == SECRET_MASK and _is_password_field(name, schema):
            row = existing.get(name)
            if row is None or not row.param_value:
                raise ValueError("A masked value requires an existing secret")
            values[name] = row.param_value
        else:
            values[name] = _encrypt_if_needed(name, value, schema)

    saved: List[ConnectionParam] = []
    for name, value in values.items():
        row = existing.get(name)
        if row is None:
            row = ConnectionParam(connection_id=connection_id, param_name=name, param_value=value)
            get_db().add(row)
        else:
            row.param_value = value
        saved.append(row)
    await finish_write(commit=commit, db=get_db())
    return saved


async def validate_params(service_id: int, params: Dict[str, Optional[str]]) -> None:
    """Validate a whole parameter batch before writing any EAV row."""
    await _validated_tool_params(service_id, params)


async def _validated_tool_params(service_id: int, params: Dict[str, Optional[str]]) -> Service:
    from app.services.facade import get_service_by_id, get_runtime_global_params

    tool = await get_service_by_id(service_id)
    if tool is None:
        raise ValueError("Service not found")
    definitions = tool.connection.params
    mail_poll_parameter = tool.mail.param_map.get("poll_interval_minutes") if tool.mail is not None else None
    _, forced = await get_runtime_global_params(service_id, decrypt_passwords=False)
    for name, value in params.items():
        definition = definitions.get(name)
        if definition is None:
            raise ValueError("Unknown connection parameter")
        if name in forced and value not in (None, ""):
            raise ValueError("Connection parameter is imposed globally")
        if value in (None, ""):
            continue
        validate_param_value(definition.type, value)
        if tool.calendar and tool.calendar.param_map.get("sync_interval_hours") == name and not 1 <= int(value) <= 8760:
            raise ValueError("Calendar synchronization interval must be a whole number of hours between 1 and 8760")
        if name == mail_poll_parameter and not 1 <= int(value) <= 1440:
            raise ValueError("Mail polling interval must be a whole number of minutes between 1 and 1440")
        if definition.options and value not in {option.value for option in definition.options}:
            raise ValueError("Connection parameter must be one of the fixed options")
    return tool


def validate_param_value(type_name: str, value: str) -> None:
    if len(value.encode()) > 65536:
        raise ValueError("Connection parameter exceeds the size limit")
    if type_name in {"integer", "user", "agent"}:
        try:
            int(value)
        except ValueError:
            raise ValueError("An integer connection parameter is required") from None
    elif type_name == "boolean" and value.lower() not in {"true", "false", "0", "1"}:
        raise ValueError("A boolean connection parameter is required")


def _require_scope_write(params: Mapping[str, object], authorized: bool) -> None:
    from app.services.contracts import LOCAL_SCOPE_PARAMS
    if LOCAL_SCOPE_PARAMS.intersection(params) and not authorized:
        raise PermissionError("Management scope requires explicit human global delegation")


async def delete_param(connection_id: int, param_name: str, *, commit: bool = True,
                       scope_edit_authorized: bool = False) -> bool:
    _require_scope_write({param_name: None}, scope_edit_authorized)
    await require_editable_connection_params(connection_id, [param_name])
    db = get_db()
    result = await db.execute(
        delete(ConnectionParam).where(
            ConnectionParam.connection_id == connection_id,
            ConnectionParam.param_name == param_name
        )
    )
    await finish_write(commit=commit, db=get_db())
    return cast(CursorResult[Any], result).rowcount > 0


async def delete_all_params(connection_id: int) -> int:
    from app.services.contracts import LOCAL_SCOPE_PARAMS

    await require_editable_connection(connection_id)
    db = get_db()
    result = await db.execute(
        delete(ConnectionParam).where(ConnectionParam.connection_id == connection_id,
                                      ConnectionParam.param_name.not_in(LOCAL_SCOPE_PARAMS))
    )
    await db.commit()
    return cast(CursorResult[Any], result).rowcount


async def get_param(
    connection_id: int,
    param_name: str,
    decrypt: bool = True
) -> Optional[str]:
    _, params = await get_params_as_dict(
        connection_id,
        decrypt_passwords=decrypt,
    )
    value = params.get(param_name)
    return str(value) if value not in (None, "") else None


async def get_tools_by_agent(agent_id: int) -> List[Service]:
    from app.services import facade as service
    db = get_db()
    result = await db.execute(
        select(Connection).where(
            Connection.agent_id == agent_id,
            Connection.active == True
        )
    )
    connections = result.scalars().all()
    tools: List[Service] = []
    for connection in connections:
        tool = await service.get_service_by_id(connection.service_id)
        if tool:
            tools.append(tool)
    return tools


@dataclass(frozen=True)
class ActiveConnectionRef:
    id: int
    service_id: int


async def active_connection_refs(agent_id: int) -> tuple[ActiveConnectionRef, ...]:
    """Read only the identities needed for discovery, in stable account order."""
    rows = await get_db().execute(select(Connection.id, Connection.service_id).where(
        Connection.agent_id == agent_id, Connection.active.is_(True)).order_by(Connection.id))
    return tuple(ActiveConnectionRef(identity, service_id) for identity, service_id in rows)


async def get_connections_by_agent(agent_id: int, *, active_only: bool = True) -> List[Connection]:
    db = get_db()
    statement = (
        select(Connection)
        .options(joinedload(Connection.params, innerjoin=False))
        .where(Connection.agent_id == agent_id)
    )
    if active_only:
        statement = statement.where(Connection.active.is_(True))
    result = await db.execute(statement)
    return list(result.unique().scalars().all())


async def get_agent_ids_by_tool(service_id: int) -> List[int]:
    """Return agents whose catalog can be affected by a tool-level change."""

    result = await get_db().execute(
        select(Connection.agent_id)
        .where(Connection.service_id == service_id)
        .distinct()
        .order_by(Connection.agent_id)
    )
    return [int(agent_id) for agent_id in result.scalars().all()]


# ==========================================================================
# MCP function exposure cascade: connection overrides tool.
# ==========================================================================
# Row-presence cascade, enabled by default:
# 1. a connection row wins;
# 2. otherwise a tool row wins;
# 3. otherwise the function is enabled.
# The runtime consumes the resulting denylist.


def function_state_label(enabled: bool | str | None) -> FunctionState:
    """Read both the expanded policy and the transitional legacy boolean."""
    if enabled is None:
        return "default"
    if isinstance(enabled, str):
        if enabled not in {"enabled", "disabled", "ask"}:
            raise ValueError("Invalid function policy")
        return cast(FunctionState, enabled)
    return "enabled" if enabled else "disabled"


def stored_function_state(row: ConnectionFunctionState | ServiceFunctionState) -> EffectiveFunctionState:
    return cast(EffectiveFunctionState, function_state_label(row.state if row.state is not None else row.enabled))


def resolve_function_state(function_name: str, conn_states: Mapping[str, bool | str],
                           tool_states: Mapping[str, bool | str], *,
                           default: EffectiveFunctionState = "enabled") -> EffectiveFunctionState:
    value = conn_states.get(function_name, tool_states.get(function_name, default))
    return cast(EffectiveFunctionState, function_state_label(value))


def project_function_policy(function_name: str, conn_states: Mapping[str, bool | str],
                            tool_states: Mapping[str, bool | str], *,
                            default: EffectiveFunctionState = "enabled",
                            capability_kind: CapabilityKind = "tool", native: bool = False) -> Dict[str, Any]:
    effective = resolve_function_state(function_name, conn_states, tool_states, default=default)
    origin = "connection" if function_name in conn_states else "tool" if function_name in tool_states else "software"
    return {
        "name": function_name, "capability_kind": capability_kind,
        "connection_state": function_state_label(conn_states.get(function_name)),
        "global_state": function_state_label(tool_states.get(function_name)),
        "effective": effective != "disabled", "effective_state": effective,
        "default_state": default, "policy_source": origin,
        "state_source": origin if origin != "software" else "native_default" if native else "external_default",
    }


def resolve_function_enabled(
    function_name: str,
    conn_states: Mapping[str, bool | str],
    tool_states: Mapping[str, bool | str],
) -> bool:
    """Resolve a function through the enabled-by-default cascade."""
    return resolve_function_state(function_name, conn_states, tool_states) != "disabled"


async def list_function_states(connection_id: int) -> List[ConnectionFunctionState]:
    """Return connection-level state rows."""
    db = get_db()
    result = await db.execute(
        select(ConnectionFunctionState).execution_options(populate_existing=True).where(
            ConnectionFunctionState.connection_id == connection_id
        )
    )
    return list(result.scalars().all())


async def list_service_function_states(service_id: int) -> List[ServiceFunctionState]:
    """Return global tool-level state rows."""
    db = get_db()
    result = await db.execute(
        select(ServiceFunctionState).execution_options(populate_existing=True).where(ServiceFunctionState.service_id == service_id)
    )
    return list(result.scalars().all())


async def list_service_tool_policies(service_ids: Collection[int]) -> dict[int, dict[str, EffectiveFunctionState]]:
    """Read stored service-wide tool rules, including legacy boolean decisions."""
    if not service_ids:
        return {}
    rows = await get_db().scalars(select(ServiceFunctionState).where(
        ServiceFunctionState.service_id.in_(service_ids),
        ServiceFunctionState.capability_kind == "tool",
    ))
    policies: dict[int, dict[str, EffectiveFunctionState]] = {}
    for row in rows:
        policies.setdefault(row.service_id, {})[row.function_name] = stored_function_state(row)
    return policies


async def get_disabled_function_names(connection: Connection, *, capability_kind: CapabilityKind = "tool") -> set[str]:
    """Return function names disabled for a connection after cascade resolution."""
    conn_states = {s.function_name: stored_function_state(s) for s in await list_function_states(connection.id) if (s.capability_kind or "tool") == capability_kind}
    tool_states = {s.function_name: stored_function_state(s) for s in await list_service_function_states(connection.service_id) if (s.capability_kind or "tool") == capability_kind}
    defaults: set[str] = set()
    if capability_kind == "tool":
        defaults = (await _default_blocked_functions({connection.service_id})).get(connection.service_id, set())
    return {
        name
        for name in (set(conn_states) | set(tool_states) | defaults)
        if resolve_function_state(name, conn_states, tool_states,
            default="disabled" if name in defaults else "enabled") == "disabled"
    }


async def _default_blocked_functions(service_ids: set[int]) -> dict[int, set[str]]:
    from app.services import ServiceModel, load_mcp_tools

    by_code: dict[str, set[str]] = {}
    for definition in load_mcp_tools():
        if definition.default_blocked:
            by_code.setdefault(definition.service_code, set()).add(definition.name)
    if not by_code:
        return {}
    return {identity: by_code[code] for identity, code in await get_db().execute(
        select(ServiceModel.id, ServiceModel.code).where(ServiceModel.id.in_(service_ids), ServiceModel.code.in_(by_code)),
    )}


async def get_disabled_function_names_many(connections: Collection[Connection | ActiveConnectionRef], *,
                                           capability_kind: CapabilityKind = "tool") -> dict[int, set[str]]:
    """Resolve the same local/global cascade for one freshly loaded page."""
    if not connections:
        return {}
    local: dict[int, dict[str, bool | str]] = {}
    global_states: dict[int, dict[str, bool | str]] = {}
    local_rows = select(literal(True), ConnectionFunctionState.connection_id, ConnectionFunctionState.function_name,
        ConnectionFunctionState.state, ConnectionFunctionState.enabled).where(
        ConnectionFunctionState.connection_id.in_([connection.id for connection in connections]),
        ConnectionFunctionState.capability_kind == capability_kind,
    )
    service_rows = select(literal(False), ServiceFunctionState.service_id, ServiceFunctionState.function_name,
        ServiceFunctionState.state, ServiceFunctionState.enabled).where(
        ServiceFunctionState.service_id.in_({connection.service_id for connection in connections}),
        ServiceFunctionState.capability_kind == capability_kind,
    )
    for is_local, identity, name, state, enabled in await get_db().execute(union_all(local_rows, service_rows)):
        states = local if is_local else global_states
        states.setdefault(identity, {})[name] = state if state is not None else enabled
    defaults = await _default_blocked_functions({connection.service_id for connection in connections}) if capability_kind == "tool" else {}
    result: dict[int, set[str]] = {}
    for connection in connections:
        overrides, inherited = local.get(connection.id, {}), global_states.get(connection.service_id, {})
        blocked = defaults.get(connection.service_id, set())
        result[connection.id] = {name for name in overrides.keys() | inherited.keys() | blocked
                                 if resolve_function_state(name, overrides, inherited,
                                     default="disabled" if name in blocked else "enabled") == "disabled"}
    return result


def _validate_capability_name(name: str, kind: CapabilityKind) -> None:
    if not name or len(name.encode("utf-8")) > (2000 if kind == "resource" else 255):
        raise ValueError("Invalid bounded MCP capability name")


async def set_connection_function_state(
    connection_id: int,
    function_name: str,
    state: FunctionState,
    *, commit: bool = True,
    capability_kind: CapabilityKind = "tool",
) -> None:
    """Apply a connection-level state; ``default`` deletes the override row."""
    _validate_capability_name(function_name, capability_kind)
    connection = await get_connection(connection_id)
    if connection is None:
        raise ValueError("Connection not found")
    await lock_services([connection.service_id], db=get_db())
    db = get_db()
    result = await db.execute(
        select(ConnectionFunctionState).execution_options(populate_existing=True).where(
            ConnectionFunctionState.connection_id == connection_id,
            ConnectionFunctionState.function_name == function_name,
            ConnectionFunctionState.capability_kind == capability_kind,
        )
    )
    row = result.scalar_one_or_none()

    if state == "default":
        if row:
            await db.delete(row)
            await finish_write(commit=commit, db=get_db())
        return

    enabled = state == "enabled"
    if row:
        row.enabled = enabled
        row.state = state
    else:
        db.add(ConnectionFunctionState(
            connection_id=connection_id,
            function_name=function_name,
            enabled=enabled,
            state=state,
            capability_kind=capability_kind,
        ))
    await finish_write(commit=commit, db=get_db())


async def set_service_function_state(
    service_id: int,
    function_name: str,
    state: FunctionState,
    *, commit: bool = True,
    capability_kind: CapabilityKind = "tool",
) -> None:
    """Apply a tool-level state; ``default`` deletes the override row."""
    _validate_capability_name(function_name, capability_kind)
    await lock_services([service_id], db=get_db())
    db = get_db()
    result = await db.execute(
        select(ServiceFunctionState).execution_options(populate_existing=True).where(
            ServiceFunctionState.service_id == service_id,
            ServiceFunctionState.function_name == function_name,
            ServiceFunctionState.capability_kind == capability_kind,
        )
    )
    row = result.scalar_one_or_none()

    if state == "default":
        if row:
            await db.delete(row)
            await finish_write(commit=commit, db=get_db())
        return

    enabled = state == "enabled"
    if row:
        row.enabled = enabled
        row.state = state
    else:
        db.add(ServiceFunctionState(
            service_id=service_id,
            function_name=function_name,
            enabled=enabled,
            state=state,
            capability_kind=capability_kind,
        ))
    await finish_write(commit=commit, db=get_db())


async def set_global_function_state_and_inherit(
    connection: Connection,
    function_name: str,
    state: FunctionState,
    *,
    capability_kind: CapabilityKind = "tool",
) -> None:
    """Save the global rule and clear only this connection's override atomically."""
    await set_service_function_state(
        connection.service_id, function_name, state, commit=False, capability_kind=capability_kind,
    )
    await set_connection_function_state(
        connection.id, function_name, "default", commit=False, capability_kind=capability_kind,
    )
    await finish_write(commit=True, db=get_db())


async def resolve_function(connection: Connection, function_name: str, *, capability_kind: CapabilityKind = "tool") -> Dict[str, Any]:
    """Resolve connection, tool, and effective state without querying MCP."""
    from app.services import facade as tools
    from app.services import load_mcp_tools, native_service_codes_for_service

    tool = await tools.get_service_by_id(connection.service_id)
    default: EffectiveFunctionState = "enabled"
    native = False
    if tool is not None and capability_kind == "tool":
        for definition in load_mcp_tools():
            if definition.name == function_name and definition.service_code in native_service_codes_for_service(tool):
                default = definition.default_state
                native = True
                break
    conn_states = {s.function_name: stored_function_state(s) for s in await list_function_states(connection.id) if (s.capability_kind or "tool") == capability_kind}
    tool_states = {s.function_name: stored_function_state(s) for s in await list_service_function_states(connection.service_id) if (s.capability_kind or "tool") == capability_kind}
    return project_function_policy(function_name, conn_states, tool_states, default=default,
                                   capability_kind=capability_kind, native=native)


async def resolve_function_states_many(connection_ids: Collection[int], function_name: str, *,
                                       capability_kind: CapabilityKind = "tool") -> dict[int, EffectiveFunctionState]:
    """Resolve live local/global/native defaults in a bounded number of queries.

    Inactive or missing connections are omitted. Temporary action grants are not
    permanent function states and cannot enable automatic context consumption.
    """
    if not connection_ids:
        return {}
    from app.services import facade as tools
    from app.services import load_mcp_tools, native_service_codes_for_service

    rows = (await get_db().execute(select(Connection.id, Connection.service_id,
        ConnectionFunctionState.state, ConnectionFunctionState.enabled,
        ServiceFunctionState.state, ServiceFunctionState.enabled)
        .outerjoin(ConnectionFunctionState, (ConnectionFunctionState.connection_id == Connection.id)
            & (ConnectionFunctionState.function_name == function_name)
            & (ConnectionFunctionState.capability_kind == capability_kind))
        .outerjoin(ServiceFunctionState, (ServiceFunctionState.service_id == Connection.service_id)
            & (ServiceFunctionState.function_name == function_name)
            & (ServiceFunctionState.capability_kind == capability_kind))
        .where(Connection.id.in_(connection_ids), Connection.active.is_(True)))).all()
    services = await tools.get_services_by_ids({row.service_id for row in rows})
    definitions = [definition for definition in load_mcp_tools() if definition.name == function_name] if capability_kind == "tool" else []
    defaults: dict[int, EffectiveFunctionState] = {}
    for service_id, tool in services.items():
        codes = native_service_codes_for_service(tool)
        default: EffectiveFunctionState = "enabled"
        for definition in definitions:
            if definition.service_code in codes:
                default = definition.default_state
                break
        defaults[service_id] = default
    return {identity: resolve_function_state(function_name,
        {function_name: state if state is not None else enabled} if enabled is not None else {},
        {function_name: inherited if inherited is not None else inherited_enabled} if inherited_enabled is not None else {},
        default=defaults.get(service_id, "enabled"))
        for identity, service_id, state, enabled, inherited, inherited_enabled in rows}


async def connection_tool_options(*, include_globals: bool = False) -> list[dict[str, Any]]:
    from app.services import service, has_function_permissions
    from app.services.facade import is_desktop_mcp_url, public_connection_schema, service_can_edit
    records = await service.get_all_service_records()
    return [{"id": t.id, "code": t.code, "label": t.label, "description": t.description,
             "icon": t.icon,
             "can_disable": t.can_disable, "can_edit": service_can_edit(t), "capabilities": t.capabilities or [],
             "has_mcp": bool(t.mcp_config), "has_api": bool(t.rest_config),
             "has_function_permissions": has_function_permissions(t),
             "has_file_share": bool(t.file_share_config), "has_messenger": bool(t.messenger_config),
             "has_mail": t.mail_config is not None, "has_calendar": t.calendar_config is not None,
             "has_listener": bool(t.listener_config),
             "desktop_mcp_relay": is_desktop_mcp_url(t.mcp_config.get("url")) if t.mcp_config else False,
             "mcp_config": {"type": t.mcp_config.get("type"),
                 "auth": {"type": cast(dict[str, object], t.mcp_config.get("auth") or {}).get("type", "none")}} if t.mcp_config else None,
             "calendar_config": {"settings": {name: t.calendar_config.get("settings", {}).get(name, "")
                 for name in ("source_kind", "auth_type")}} if t.calendar_config else None,
             "connection_schema": public_connection_schema(service.connection_schema_for_service(t)),
             "global_params": {name: value.model_dump(mode="json") for name, value in service.public_global_params(t).items()} if include_globals else {},
             "created_at": t.created_at, "updated_at": t.updated_at}
            for t in records]


async def tool_connection_options(service_code: str, *, agent_ids: Collection[int] | None, protocol: bool = False) -> list[dict[str, Any]]:
    from app.services import ServiceModel
    from app.agent import Agent
    statement = select(Connection.id, Connection.agent_id, Agent.first_name, Agent.last_name, ServiceModel.label).join(
        ServiceModel, ServiceModel.id == Connection.service_id).join(Agent, Agent.id == Connection.agent_id).where(
        ((ServiceModel.calendar_config.is_not(None) & (ServiceModel.calendar_config != JSON.NULL)) if service_code == "calendar"
         else (ServiceModel.mail_config.is_not(None) & (ServiceModel.mail_config != JSON.NULL)))
        if protocol else ServiceModel.code == service_code).order_by(Connection.id)
    if agent_ids is not None:
        statement = statement.where(Connection.agent_id.in_(agent_ids))
    return [{"id": identity, "agent_id": agent_id, "label": f"{first} {last} · {provider}" if protocol else f"{first} {last}"}
            for identity, agent_id, first, last, provider in (await get_db().execute(statement)).all()]
