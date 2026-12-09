"""Persistence and configuration of Galaris Services."""

from typing import Any, Dict, List, Optional, Tuple, cast
from collections.abc import Collection

from loguru import logger
import yaml
from pydantic import ValidationError
from sqlalchemy import func, or_, select
from sqlalchemy.orm import load_only

from core.database import get_db
from core.i18n import render_prompt, tr
from core.util import get_encryption_service
from .models import Service as ServiceModel
from .contracts import LOCAL_SCOPE_PARAMS
from .rest_contracts import RestConfig
from .administration_lock import lock_services, finish_write
from .deletion import DeletionConflict, ServiceDeletionImpact
from .parameter_definitions import with_standard_params
from .protocols import ProtocolConfig, protocol_parameter_bindings, protocol_parameters, referenced_protocol_params, with_protocol_params
from .mcp_authentication import mcp_auth_mode, mcp_secret_parameters, replace_mcp_auth
from .capabilities import CONFIG_FIELDS, configuration_values, effective_capabilities, resolve_selections
from .secrets import (
    MCP_AUTH_MODE_EXPLICIT,
    SecretPlaceholderWithoutValue,
    export_listener_config,
    export_messenger_config,
    export_mcp_config,
    password_default_fields,
    protect_listener_config,
    protect_messenger_config,
    protect_mcp_config,
    public_connection_schema,
    runtime_listener_config,
    runtime_messenger_config,
    runtime_mcp_config,
)
from .schemas import (
    ConnectionParamDef,
    ConnectionSchema,
    ConnectedExternalService,
    FileShareConfig,
    ListenerConfig,
    MessengerConfig,
    McpConfig,
    ConversationToolSource,
    WorkConfig,
    Service,
    ServiceCreate,
    ServiceGlobalParamPublic,
    ServiceGlobalParamsUpdate,
    ServiceUpdate,
)


_encryption = get_encryption_service()


async def get_service_codes(service_ids: set[int]) -> dict[int, str]:
    """Resolve stable codes in one query without loading credentials or configuration."""
    if not service_ids:
        return {}
    rows = await get_db().execute(select(ServiceModel.id, ServiceModel.code).where(ServiceModel.id.in_(service_ids)))
    return {service_id: code for service_id, code in rows}


async def connected_external_services(agent_id: int) -> list[ConnectedExternalService]:
    """Project active external integrations without reading connection credentials."""
    from app.connection import Connection
    from .mandatory_services import INTEGRATED_SERVICE_CODES

    external_protocols = (
        ServiceModel.mcp_config, ServiceModel.rest_config, ServiceModel.file_share_config,
        ServiceModel.messenger_config, ServiceModel.mail_config, ServiceModel.calendar_config,
    )
    query = (
        select(ServiceModel.code, ServiceModel.label)
        .join(Connection, Connection.service_id == ServiceModel.id)
        .where(
            Connection.agent_id == agent_id,
            Connection.active.is_(True),
            ServiceModel.code.not_in(INTEGRATED_SERVICE_CODES),
            or_(*(func.jsonb_typeof(config) == "object" for config in external_protocols)),
        )
        .distinct()
        .order_by(ServiceModel.label, ServiceModel.code)
    )
    return [ConnectedExternalService(code=code, label=label) for code, label in await get_db().execute(query)]


def connection_schema_for_service(record: ServiceModel) -> Dict[str, Any]:
    declared = record.connection_schema or {}
    rest_params = _rest_parameter_references(record.rest_config) & (declared.get("params") or {}).keys()
    schema = with_protocol_params(declared,
        mail=ProtocolConfig.model_validate(record.mail_config) if record.mail_config is not None else None,
        calendar=ProtocolConfig.model_validate(record.calendar_config) if record.calendar_config is not None else None,
        preserve=rest_params | referenced_protocol_params(record.messenger_config, record.file_share_config,
            record.listener_config, mcp_config=record.mcp_config))
    params = cast(dict[str, dict[str, Any]], schema.get("params") or {})
    for name in rest_params & params.keys():
        definition = params[name]
        description = definition.get("description") or ""
        for protocol in ("mail", "calendar"):
            if (getattr(record, f"{protocol}_config") is None and definition.get("builtin")
                and description == f"services.connectionParamDescriptions.{protocol}.{name}"):
                # A retained reference is now an ordinary, editable Service parameter.
                params[name] = {**definition, "builtin": False, "label": "", "description": ""}
                break
    for name in mcp_secret_parameters(record.mcp_config) & params.keys():
        params[name] = {**params[name], "type": "password"}
    return with_standard_params(schema, code=record.code,
                                file_share_config=record.file_share_config,
                                messenger_config=record.messenger_config, has_mail=record.mail_config is not None)


def _connection_param_definitions(record: ServiceModel) -> Dict[str, Dict[str, Any]]:
    schema = connection_schema_for_service(record)
    return cast(Dict[str, Dict[str, Any]], schema.get("params") or {})


def _global_param_entries(record: ServiceModel) -> Dict[str, Dict[str, Any]]:
    return cast(Dict[str, Dict[str, Any]], record.global_params or {})


def _global_param_is_secret(definition: Dict[str, Any]) -> bool:
    return str(definition.get("type") or "string") == "password"


def default_global_params(connection_schema: Dict[str, Any]) -> Dict[str, Dict[str, Any]]:
    """Seed schema defaults as editable global values for a newly initialized Service."""

    definitions = cast(Dict[str, Dict[str, Any]], connection_schema.get("params") or {})
    result: Dict[str, Dict[str, Any]] = {}
    for name, definition in definitions.items():
        if name in LOCAL_SCOPE_PARAMS:
            continue
        default = definition.get("default")
        value = str(default) if default not in (None, "") else None
        result[name] = {"value": value, "forced": False}
    return result


def merge_default_global_params(
    global_params: Dict[str, Any] | None,
    connection_schema: Dict[str, Any],
) -> Dict[str, Dict[str, Any]]:
    """Add newly declared parameters without changing administrator-owned values."""

    merged = {
        name: dict(cast(Dict[str, Any], entry))
        for name, entry in (global_params or {}).items()
        if isinstance(entry, dict)
    }
    for name, entry in default_global_params(connection_schema).items():
        merged.setdefault(name, entry)
    return merged


def public_global_params(record: ServiceModel) -> Dict[str, ServiceGlobalParamPublic]:
    """Return every declared parameter without exposing global secret values."""

    entries = _global_param_entries(record)
    result: Dict[str, ServiceGlobalParamPublic] = {}
    for name, definition in _connection_param_definitions(record).items():
        if name in LOCAL_SCOPE_PARAMS:
            continue
        entry = entries.get(name) or {}
        stored = entry.get("value")
        configured = isinstance(stored, str) and stored != ""
        secret = _global_param_is_secret(definition) or isinstance(stored, str) and _encryption.is_encrypted(stored)
        result[name] = ServiceGlobalParamPublic(
            value=None if secret or not configured else str(stored),
            configured=configured,
            secret=secret,
            forced=bool(entry.get("forced")) if configured else False,
        )
    return result


async def get_runtime_global_params(
    service_id: int,
    *,
    decrypt_passwords: bool = True,
) -> tuple[Dict[str, Any], set[str]]:
    """Resolve configured Service values and names whose global value is imposed."""

    record = await get_service_record_by_id(service_id)
    if record is None:
        return {}, set()
    definitions = _connection_param_definitions(record)
    values: Dict[str, Any] = {}
    forced: set[str] = set()
    for name, entry in _global_param_entries(record).items():
        if name in LOCAL_SCOPE_PARAMS:
            continue
        definition = definitions.get(name)
        if definition is None:
            continue
        stored = entry.get("value")
        if not isinstance(stored, str) or stored == "":
            continue
        value = stored
        if decrypt_passwords and _global_param_is_secret(definition):
            value = _encryption.decrypt(stored) if _encryption.is_encrypted(stored) else stored
        values[name] = value
        if bool(entry.get("forced")):
            forced.add(name)
    return values, forced


async def update_global_params(
    service_id: int,
    data: ServiceGlobalParamsUpdate,
    *, commit: bool = True,
) -> ServiceModel | None:
    """Persist administrator-owned global values without changing the Service definition."""

    db = get_db()
    await lock_services([service_id], db=get_db())
    record = await db.get(ServiceModel, service_id)
    if record is None:
        return None
    if record.can_disable is False:
        raise ValueError(await tr("services.errors.system_read_only"))
    definitions = _connection_param_definitions(record)
    unknown = sorted(set(data.params) - set(definitions))
    if LOCAL_SCOPE_PARAMS.intersection(data.params):
        raise ValueError("Management scope is configured per connection only")
    if unknown:
        raise ValueError(f"Unknown connection parameter(s): {', '.join(unknown)}")

    entries = {name: dict(entry) for name, entry in _global_param_entries(record).items()}
    for name, update in data.params.items():
        definition = definitions[name]
        previous = entries.get(name) or {}
        previous_value = previous.get("value")
        value: str | None
        if update.clear:
            value = None
        elif update.value is None:
            value = str(previous_value) if isinstance(previous_value, str) else None
        else:
            value = update.value if update.value.strip() else None

        from core.util import SECRET_MASK
        from app.connection.facade import validate_param_value

        if value == SECRET_MASK:
            if not previous_value:
                raise ValueError("A masked value requires an existing secret")
            value = str(previous_value)
        if value is not None:
            validate_param_value(str(definition.get("type") or "string"), value)
            options = ConnectionParamDef.model_validate(definition).options
            if options and value not in {option.value for option in options}:
                raise ValueError("Connection parameter must be one of the fixed options")

        if value is not None and _global_param_is_secret(definition):
            if not _encryption.is_encrypted(value):
                value = _encryption.encrypt(value)
        entries[name] = {
            "value": value,
            "forced": bool(update.forced and value is not None),
        }

    record.global_params = entries
    await finish_write(commit=commit, db=get_db())
    await db.refresh(record)
    logger.info(
        "Global connection parameters updated for Service {} (fields={})",
        record.code,
        ",".join(sorted(data.params)),
    )
    return record


async def _validate_connection_schema(config: Dict[str, Any]) -> None:
    fields = password_default_fields(config)
    if fields:
        raise ValueError(
            render_prompt(
                await tr("services.errors.password_default_forbidden"),
                fields=", ".join(fields),
            )
        )


def _messenger_secret_fields(service: str) -> frozenset[str]:
    from app.messenger import get_spec

    spec = get_spec(service)
    if spec is None:
        return frozenset()
    return frozenset(
        param.name for param in spec.tool_params if param.type == "password"
    )


messenger_secret_fields = _messenger_secret_fields


async def _validate_messenger_config(
    config: Dict[str, Any],
    connection_schema: Dict[str, Any],
) -> None:
    from app.messenger import get_spec

    service = str(config.get("service") or "")
    spec = get_spec(service)
    if spec is None:
        raise ValueError(f"Unknown Messenger bridge: {service or '<empty>'}.")
    settings = cast(Dict[str, Any], config.get("settings") or {})
    param_map = cast(Dict[str, Any], config.get("param_map") or {})
    connection_params = cast(Dict[str, Any], connection_schema.get("params") or {})
    for definition in spec.tool_params:
        if definition.required and not settings.get(definition.name):
            raise ValueError(
                f"Messenger bridge {service} requires Service setting "
                f"{definition.name}."
            )
    for definition in spec.connection_params:
        mapped_name = str(param_map.get(definition.name) or "")
        if definition.required and not mapped_name:
            raise ValueError(
                f"Messenger bridge {service} requires a mapping for "
                f"{definition.name}."
            )
        if mapped_name and mapped_name not in connection_params:
            raise ValueError(
                f"Messenger bridge {service} maps {definition.name} to unknown "
                f"connection parameter {mapped_name}."
            )


async def _protect_messenger(
    config: Dict[str, Any],
    *,
    existing: Dict[str, Any] | None = None,
) -> Dict[str, Any]:
    try:
        service = str(config.get("service") or "")
        return protect_messenger_config(
            config,
            secret_fields=_messenger_secret_fields(service),
            existing=existing,
        )
    except SecretPlaceholderWithoutValue as exc:
        raise ValueError(
            render_prompt(
                await tr("services.errors.secret_placeholder_without_value"),
                field=exc.field,
            )
        ) from exc


async def _protect_mcp(
    config: Dict[str, Any],
    *,
    existing: Dict[str, Any] | None = None,
) -> Dict[str, Any]:
    try:
        return {**protect_mcp_config(config, existing=existing), MCP_AUTH_MODE_EXPLICIT: True}
    except SecretPlaceholderWithoutValue as exc:
        raise ValueError(
            render_prompt(
                await tr("services.errors.secret_placeholder_without_value"),
                field=exc.field,
            )
        ) from exc


async def _protect_listener(
    config: Dict[str, Any],
    *,
    existing: Dict[str, Any] | None = None,
) -> Dict[str, Any]:
    try:
        return protect_listener_config(config, existing=existing)
    except SecretPlaceholderWithoutValue as exc:
        raise ValueError(
            render_prompt(
                await tr("services.errors.secret_placeholder_without_value"),
                field=exc.field,
            )
        ) from exc


# =============================================================================
# Database record to internal schema conversion.
# =============================================================================

def _validate_rest_config(config: RestConfig | None, schema: dict[str, Any]) -> None:
    if config is None:
        return
    definitions = cast(dict[str, dict[str, Any]], schema.get("params") or {})
    if config.base_url.startswith("${connection:"):
        name = config.base_url[len("${connection:"):-1]
        if definitions.get(name, {}).get("type") == "password":
            raise ValueError("The REST base URL parameter cannot be secret")
    if any(not name or name not in definitions for name in config.connection_parameters()):
        raise ValueError("REST configuration must reference declared connection parameters")
    secret = config.auth.secret_parameter()
    if secret is not None and definitions[secret].get("type") != "password":
        raise ValueError("REST authentication parameters must use the password type")


def _rest_parameter_references(config: object) -> set[str]:
    if not config:
        return set()
    try:
        return RestConfig.model_validate(config).connection_parameters()
    except ValidationError:
        # A malformed saved REST setting cannot add fields to connection forms.
        return set()


def _to_internal(record: ServiceModel) -> Service:
    return Service(
        code=record.code,
        capabilities=effective_capabilities(record),
        can_disable=record.can_disable,
        label=record.label,
        rest_config=RestConfig.model_validate(record.rest_config) if record.rest_config else None,
        mail_config=ProtocolConfig.model_validate(record.mail_config) if record.mail_config is not None else None,
        calendar_config=ProtocolConfig.model_validate(record.calendar_config) if record.calendar_config is not None else None,
        description=record.description or "",
        mcp_config=(
            McpConfig(**runtime_mcp_config(record.mcp_config))
            if record.mcp_config
            else None
        ),
        file_share_config=(FileShareConfig(**record.file_share_config) if record.file_share_config else
            FileShareConfig(service="mail", base_url="") if record.mail_config is not None else None),
        messenger_config=(
            MessengerConfig(
                **runtime_messenger_config(
                    record.messenger_config,
                    secret_fields=_messenger_secret_fields(
                        str(record.messenger_config.get("service") or "")
                    ),
                )
            )
            if record.messenger_config
            else MessengerConfig(service="mail") if record.mail_config is not None else None
        ),
        listener_config=(
            ListenerConfig(**runtime_listener_config(record.listener_config))
            if record.listener_config
            else None
        ),
        connection_schema=ConnectionSchema(**connection_schema_for_service(record)),
        work_config=WorkConfig(**record.work_config) if record.work_config else None,
        conversation_tools=record.conversation_tools,
    )


# =============================================================================
# Database CRUD.
# =============================================================================

async def create_service(data: ServiceCreate, *, commit: bool = True) -> ServiceModel:
    normalized = data.model_dump()
    selected = resolve_selections(normalized, data.capabilities)
    data = ServiceCreate.model_validate({**normalized, "capabilities": selected})
    from app.file_share import validate_external_service_code

    validate_external_service_code(
        data.code,
        file_share=data.file_share_config is not None or data.mail_config is not None,
        messenger=data.messenger_config is not None,
    )
    from .assertions import service_can_edit

    if not service_can_edit(data.code):
        raise ValueError("Integrated Service definitions are software-owned")
    db = get_db()
    declared = data.connection_schema.model_dump()
    rest_params: set[str] = data.rest_config.connection_parameters() if data.rest_config else set()
    connection_schema = with_standard_params(with_protocol_params(declared,
        mail=data.mail_config, calendar=data.calendar_config, preserve=rest_params & data.connection_schema.params.keys()), code=data.code,
        file_share_config=data.file_share_config.model_dump() if data.file_share_config else None,
        messenger_config=data.messenger_config.model_dump() if data.messenger_config else None,
        has_mail=data.mail_config is not None)
    await _validate_connection_schema(connection_schema)
    _validate_rest_config(data.rest_config, connection_schema)
    messenger_config = (
        data.messenger_config.model_dump() if data.messenger_config else None
    )
    if messenger_config is not None:
        await _validate_messenger_config(messenger_config, connection_schema)
    record = ServiceModel(
        code=data.code,
        label=data.label,
        description=data.description,
        icon=data.icon.model_dump() if data.icon else None,
        catalog=data.catalog.model_dump() if data.catalog else None,
        capabilities=selected,
        rest_config=data.rest_config.model_dump() if data.rest_config else None,
        mail_config=data.mail_config.model_dump(exclude_defaults=True) if data.mail_config is not None else None,
        calendar_config=data.calendar_config.model_dump(exclude_defaults=True) if data.calendar_config is not None else None,
        mcp_config=(
            await _protect_mcp(data.mcp_config.model_dump())
            if data.mcp_config
            else None
        ),
        file_share_config=data.file_share_config.model_dump() if data.file_share_config else None,
        messenger_config=(
            await _protect_messenger(messenger_config)
            if messenger_config is not None
            else None
        ),
        listener_config=(
            await _protect_listener(data.listener_config.model_dump())
            if data.listener_config
            else None
        ),
        connection_schema=connection_schema,
        global_params=default_global_params(connection_schema),
        work_config=data.work_config.model_dump() if data.work_config else None,
    )
    if not record.description.strip():
        from .descriptions import bridge_description

        record.description = bridge_description(record.messenger_config, record.file_share_config)
    db.add(record)
    await finish_write(commit=commit, db=get_db())
    await db.refresh(record)
    from .mandatory_services import AUTO_CONNECTED_INTEGRATED_SERVICE_CODES, sync_integrated_service_connections

    if record.code in AUTO_CONNECTED_INTEGRATED_SERVICE_CODES:
        await sync_integrated_service_connections()
        await finish_write(commit=commit, db=get_db())
        await db.refresh(record)
    return record


async def update_service(service_id: int, data: ServiceUpdate, *, commit: bool = True) -> Optional[ServiceModel]:
    from app.file_share import validate_external_service_code
    from .mandatory_services import INTEGRATED_SERVICE_CODES

    db = get_db()
    await lock_services([service_id], db=get_db())
    record = await db.get(ServiceModel, service_id)
    if not record:
        return None

    from .assertions import service_can_edit

    if not service_can_edit(record):
        raise ValueError(await tr("services.errors.system_read_only"))

    # ``model_fields_set`` distinguishes omitted fields from explicit null values so overwrite
    # imports can remove old optional configuration.
    updates = data.model_dump(exclude_unset=True)
    original = configuration_values(record)
    target = {field: updates.get(field, original[field]) for field in CONFIG_FIELDS.values()}
    selected = resolve_selections(target, data.capabilities if "capabilities" in data.model_fields_set else None,
        previous=record.capabilities or [], previous_values=original)
    for field in CONFIG_FIELDS.values():
        if target[field] != updates.get(field, original[field]):
            updates[field] = target[field]
    data = ServiceUpdate.model_validate({**updates, "capabilities": selected})
    values = data.model_dump()
    old_mcp = record.mcp_config
    target_mcp = cast(dict[str, Any] | None, values["mcp_config"]) if "mcp_config" in data.model_fields_set else old_mcp
    old_auth_mode = mcp_auth_mode(old_mcp)
    auth_changed = old_mcp is not None and old_auth_mode != mcp_auth_mode(target_mcp)
    if (auth_changed or data.expected_mcp_auth_type is not None) and data.expected_mcp_auth_type != old_auth_mode:
        raise ValueError(await tr("services.errors.mcp_auth_change_confirmation"))
    retired_mcp_params: set[str] = set()
    if auth_changed and old_mcp is not None:
        target_mcp, retired_mcp_params = replace_mcp_auth(old_mcp, target_mcp)
        mail = cast(dict[str, Any] | None, target["mail_config"])
        used = referenced_protocol_params(*(target[name] for name in CONFIG_FIELDS.values()
            if name not in {"mcp_config", "rest_config"}), mcp_config=target_mcp)
        used.update(_rest_parameter_references(target["rest_config"]))
        if mail is not None and not mail.get("param_map") and not mail.get("settings"):
            used.update(str(binding["legacy_parameter"]) for binding in protocol_parameter_bindings("mail").values())
        retired_mcp_params.difference_update(used)
    if "mail_config" in data.model_fields_set and data.mail_config is None and record.mail_config is not None:
        from app.connection.facade import administration

        await administration.require_singleton_connections(service_id)
    values["mcp_config"] = target_mcp
    target_connection_schema = cast(
        Dict[str, Any],
        values.get("connection_schema")
        if "connection_schema" in data.model_fields_set
        and values.get("connection_schema") is not None
        else record.connection_schema,
    )
    target_messenger_config = cast(
        Dict[str, Any] | None,
        values.get("messenger_config")
        if "messenger_config" in data.model_fields_set
        else record.messenger_config,
    )
    target_file_share_config = (
        values.get("file_share_config")
        if "file_share_config" in data.model_fields_set
        else record.file_share_config
    )
    if record.code == "mail" and (
        target_file_share_config is not None and target_file_share_config.get("service") != "mail"
        or target_messenger_config is not None and target_messenger_config.get("service") != "mail"
    ):
        raise ValueError(await tr("services.errors.legacy_mail_namespace"))
    if record.code not in {"mail", "calendar"} and (
        record.code not in INTEGRATED_SERVICE_CODES
        or target_file_share_config is not None
        or target_messenger_config is not None
    ):
        validate_external_service_code(
            record.code,
            file_share=target_file_share_config is not None or (
                values.get("mail_config") if "mail_config" in data.model_fields_set else record.mail_config) is not None,
            messenger=target_messenger_config is not None,
        )
    raw_rest_config = values.get("rest_config") if "rest_config" in data.model_fields_set else record.rest_config
    rest_config = RestConfig.model_validate(raw_rest_config) if raw_rest_config else None
    rest_params: set[str] = rest_config.connection_parameters() if rest_config else set()
    declared: dict[str, dict[str, Any]] = dict(target_connection_schema.get("params") or {})
    for protocol in ("mail", "calendar"):
        field = f"{protocol}_config"
        if getattr(record, field) is None or field not in data.model_fields_set or values.get(field) is not None:
            continue
        old_params = cast(dict[str, dict[str, Any]], record.connection_schema.get("params") or {})
        for name, definition in protocol_parameters(protocol).items():
            previous = old_params.get(name)
            if name in rest_params and previous and previous.get("builtin") and previous.get("description") == definition["description"]:
                declared.setdefault(name, previous)
    target_connection_schema = with_protocol_params({**target_connection_schema, "params": declared},
        mail=(data.mail_config if "mail_config" in data.model_fields_set else
            ProtocolConfig.model_validate(record.mail_config) if record.mail_config is not None else None),
        calendar=(data.calendar_config if "calendar_config" in data.model_fields_set else
            ProtocolConfig.model_validate(record.calendar_config) if record.calendar_config is not None else None),
        preserve=(rest_params & declared.keys()) | referenced_protocol_params(*(values.get(name) if name in data.model_fields_set else getattr(record, name)
            for name in ("messenger_config", "file_share_config", "listener_config")),
            mcp_config=values.get("mcp_config") if "mcp_config" in data.model_fields_set else record.mcp_config))
    if target_messenger_config is not None:
        await _validate_messenger_config(
            target_messenger_config,
            target_connection_schema,
        )
    _validate_rest_config(rest_config, target_connection_schema)
    for field in data.model_fields_set:
        if field == "expected_mcp_auth_type":
            continue
        value = values[field]
        if field in {"mail_config", "calendar_config"} and value is not None:
            value = ProtocolConfig.model_validate(value).model_dump(exclude_defaults=True)
        # Preserve non-nullable text fields when a client explicitly sends null.
        if field in {"label", "description"} and value is None:
            continue
        if field == "mcp_config" and value is not None:
            value = await _protect_mcp(
                cast(Dict[str, Any], value),
                existing=record.mcp_config,
            )
        elif field == "listener_config" and value is not None:
            value = await _protect_listener(
                cast(Dict[str, Any], value),
                existing=record.listener_config,
            )
        elif field == "messenger_config" and value is not None:
            value = await _protect_messenger(
                cast(Dict[str, Any], value),
                existing=record.messenger_config,
            )
        elif field == "connection_schema" and value is not None:
            connection_schema = cast(Dict[str, Any], value)
            await _validate_connection_schema(connection_schema)
            value = target_connection_schema
        setattr(record, field, value)
    if auth_changed:
        from app.connection.facade import clear_service_mcp_authorizations, clear_service_param_values

        await clear_service_mcp_authorizations(service_id)
        await clear_service_param_values(service_id, retired_mcp_params)
        params = cast(dict[str, Any], record.connection_schema.get("params") or {})
        record.connection_schema = {**record.connection_schema, "params": {
            name: definition for name, definition in params.items() if name not in retired_mcp_params}}
        record.global_params = {name: entry for name, entry in (record.global_params or {}).items()
                                if name not in retired_mcp_params}
    if {"mcp_config", "rest_config", "connection_schema", "file_share_config", "messenger_config", "mail_config", "calendar_config"} & data.model_fields_set:
        record.connection_schema = connection_schema_for_service(record)
        record.global_params = merge_default_global_params(
            record.global_params,
            record.connection_schema,
        )
    if "label" in data.model_fields_set:
        from app.file_share import reconcile_catalogue_root_titles

        await db.flush()
        await reconcile_catalogue_root_titles(service_id=record.id)
    await finish_write(commit=commit, db=get_db())
    await db.refresh(record)
    return record


async def set_conversation_tool(
    service_id: int, name: str, *, source: ConversationToolSource, enabled: bool,
) -> bool | None:
    """Update one custom Service's conversation allowlist under the Service write lock."""
    from .assertions import service_can_edit
    from .mcp_loader import mcp_tools_by_service_code, native_service_codes_for_service

    db = get_db()
    await lock_services([service_id], db=db)
    record = await db.get(ServiceModel, service_id, populate_existing=True)
    if record is None:
        return None
    if not service_can_edit(record):
        raise ValueError(await tr("services.errors.system_read_only"))
    if not name or len(name.encode("utf-8")) > 255 or "\x00" in name:
        raise ValueError(await tr("services.errors.invalid_tool_definition"))
    supported = bool(record.mcp_config) if source == "external" else any(
        definition.name == name and definition.conversation_policy != "forbidden"
        for code in native_service_codes_for_service(record)
        for definition in mcp_tools_by_service_code().get(code, ())
    )
    if enabled and not supported:
        raise ValueError(await tr("services.errors.invalid_tool_definition"))
    policy = dict(record.conversation_tools)
    names = set(policy.get(source, ()))
    if enabled:
        names.add(name)
    else:
        names.discard(name)
    if names:
        policy[source] = sorted(names)
    else:
        policy.pop(source, None)
    record.conversation_tools = policy
    await db.commit()
    return enabled


async def deletion_impact(service_id: int) -> ServiceDeletionImpact | None:
    from .assertions import service_can_edit
    from .deletion import collect

    record = await get_service_record_by_id(service_id)
    if record is None:
        return None
    if not service_can_edit(record):
        raise ValueError(await tr("services.errors.system_read_only"))
    return (await collect(record)).impact(record)


async def delete_service(service_id: int, *, commit: bool = True, cascade: bool = False,
                      expected_version: str | None = None) -> bool:
    db = get_db()
    await lock_services([service_id], db=get_db())
    record = await db.get(ServiceModel, service_id)
    if not record:
        return False
    from .assertions import service_can_edit

    if not service_can_edit(record):
        raise ValueError(await tr("services.errors.system_read_only"))
    if cascade:
        import hmac
        from .deletion import collect, execute
        from .authorization_models import ActionAuthorization

        if not commit:
            raise ValueError("Confirmed Service deletion must own its commit")
        plan = await collect(record, lock=True)
        if not expected_version or not hmac.compare_digest(expected_version, plan.impact(record).version):
            raise DeletionConflict(await tr("services.deletion_changed"))
        pending = list((await db.scalars(select(ActionAuthorization).where(
            ActionAuthorization.id.in_([key[0] for key in plan.deleted.get("service_action_authorizations", set())]),
            ActionAuthorization.status.in_(("pending", "approved")),
        ))).all())
        effects = await execute(plan, record)
        await finish_write(commit=commit, db=db)
        for effect in effects:
            try:
                await effect()
            except Exception:
                logger.exception("Service deleted but a dependent domain could not finish its notification")
        # Missing authorizations resolve as invalidated. Withdraw their prompts and
        # wake suspended callers only after the deletion has actually committed.
        from .authorization import wake_authorization_context
        from .authorization_notifications import sync_authorization_choice

        for authorization in pending:
            authorization.status = "invalidated"
            authorization.decision_source = None
            try:
                await sync_authorization_choice(authorization)
            except Exception:
                logger.exception("Service deleted but an approval prompt could not be withdrawn")
            try:
                await wake_authorization_context(authorization.agent_id, authorization.context_key)
            except Exception:
                logger.exception("Service deleted but an authorization context could not be notified")
        return True
    from app.connection.facade import get_agent_ids_by_tool, administration

    if await get_agent_ids_by_tool(service_id) or await administration.references([], service_id=service_id):
        raise ValueError("This Service still has dependencies")
    await db.delete(record)
    await finish_write(commit=commit, db=get_db())
    return True


async def get_service_record(code: str) -> Optional[ServiceModel]:
    db = get_db()
    result = await db.execute(select(ServiceModel).where(ServiceModel.code == code).execution_options(populate_existing=True))
    return result.scalar_one_or_none()


async def get_service_record_by_id(service_id: int) -> Optional[ServiceModel]:
    db = get_db()
    return await db.scalar(select(ServiceModel).where(ServiceModel.id == service_id).execution_options(populate_existing=True))


async def get_all_service_records(*, summary_only: bool = False, service_ids: Collection[int] | None = None) -> List[ServiceModel]:
    """Read the catalogue; summary callers hydrate only their selected page later."""
    if service_ids is not None and not service_ids:
        return []
    db = get_db()
    query = select(ServiceModel).order_by(ServiceModel.code)
    if service_ids is not None:
        query = query.where(ServiceModel.id.in_(service_ids)).execution_options(populate_existing=True)
    if summary_only:
        query = query.options(load_only(ServiceModel.id, ServiceModel.code, ServiceModel.label, raiseload=True))
    result = await db.execute(query)
    return list(result.scalars().all())


# =============================================================================
# Public service interface.
# =============================================================================

async def get_service(code: str) -> Optional[Service]:
    record = await get_service_record(code)
    if not record:
        return None
    return _to_internal(record)


async def get_all_services() -> Dict[str, Service]:
    records = await get_all_service_records()
    return {r.code: _to_internal(r) for r in records}


async def list_service_codes() -> List[str]:
    db = get_db()
    result = await db.execute(select(ServiceModel.code).order_by(ServiceModel.code))
    return list(result.scalars().all())


async def has_service(code: str) -> bool:
    return await get_service_record(code) is not None


async def get_service_by_id(service_id: int) -> Optional[Service]:
    record = await get_service_record_by_id(service_id)
    if not record:
        return None
    return _to_internal(record)


async def get_services_by_ids(service_ids: Collection[int]) -> dict[int, Service]:
    """Read a fresh bounded configuration snapshot without a per-Service query."""
    if not service_ids:
        return {}
    records = await get_db().scalars(select(ServiceModel).where(ServiceModel.id.in_(service_ids))
        .execution_options(populate_existing=True))
    return {record.id: _to_internal(record) for record in records}


# =============================================================================
# Export / Import YAML
# =============================================================================

def _record_to_export_dict(record: ServiceModel) -> Dict[str, object]:
    """Serialize a tool record without exporting any write-only value."""
    d: Dict[str, object] = {"code": record.code, "label": record.label, "capabilities": effective_capabilities(record)}
    if record.description:
        d["description"] = record.description
    if record.icon:
        d["icon"] = record.icon
    if record.catalog:
        d["catalog"] = record.catalog
    if record.mcp_config:
        d["mcp_config"] = export_mcp_config(record.mcp_config)
    if record.rest_config:
        d["rest_config"] = RestConfig.model_validate(record.rest_config).model_dump()
    if record.mail_config is not None:
        d["mail_config"] = record.mail_config
    if record.calendar_config is not None:
        d["calendar_config"] = record.calendar_config
    if record.file_share_config:
        d["file_share_config"] = record.file_share_config
    if record.messenger_config:
        service = str(record.messenger_config.get("service") or "")
        d["messenger_config"] = export_messenger_config(
            record.messenger_config,
            secret_fields=_messenger_secret_fields(service),
        )
    if record.listener_config:
        d["listener_config"] = export_listener_config(record.listener_config)
    schema = connection_schema_for_service(record)
    if schema.get("params"):
        d["connection_schema"] = public_connection_schema(schema)
    if record.work_config:
        # Normalize persisted legacy JSON through the current public contract so
        # removed fields cannot reappear in exported YAML.
        d["work_config"] = WorkConfig(**record.work_config).model_dump()
    return d


def serialize_to_yaml(record: ServiceModel) -> str:
    """Return exportable YAML content for a tool."""
    from .assertions import service_can_edit

    if not service_can_edit(record):
        raise PermissionError("Internal Galaris services cannot be exported")
    return cast(str, yaml.dump(  # type: ignore[call-overload]
        _record_to_export_dict(record),
        allow_unicode=True,
        default_flow_style=False,
        sort_keys=False,
    ))


async def import_from_yaml_string(
    content: str,
    overwrite: bool = False,
) -> Tuple[ServiceModel, bool]:
    """Parse YAML and create or replace a database tool.

    Returns the record and whether it was newly created.
    """
    try:
        if len(content.encode("utf-8")) > 524_288:
            raise ValueError("Service YAML must be at most 512 KiB")
        raw: Any = yaml.safe_load(content)  # type: ignore[call-overload]
    except yaml.YAMLError as exc:
        raise ValueError(await tr("services.errors.invalid_yaml")) from exc

    if not isinstance(raw, dict):
        raise ValueError(await tr("services.errors.yaml_mapping_required"))

    data: Dict[str, Any] = cast(Dict[str, Any], raw)
    code = str(data.get("code", ""))
    if not code:
        raise ValueError(await tr("services.errors.code_missing"))

    existing = await get_service_record(code)
    if existing and not overwrite:
        raise LookupError(
            render_prompt(
                await tr("services.errors.tool_exists"),
                code=code,
            )
        )

    tool_data = ServiceCreate(**data)  # type: ignore[arg-type]
    from app.file_share import validate_external_service_code
    from .mandatory_services import INTEGRATED_SERVICE_CODES

    if (existing is None or existing.code not in {"mail", "calendar"}) and (
        existing is None
        or tool_data.code not in INTEGRATED_SERVICE_CODES
        or tool_data.file_share_config is not None
        or tool_data.messenger_config is not None
    ):
        validate_external_service_code(
            tool_data.code,
            file_share=tool_data.file_share_config is not None,
            messenger=tool_data.messenger_config is not None,
        )

    if existing:
        # Build the update from the complete schema so future fields are not omitted. Optional
        # nulls are included to mirror imported YAML exactly.
        update = ServiceUpdate(**tool_data.model_dump(exclude={"code"}),
                               expected_mcp_auth_type=mcp_auth_mode(existing.mcp_config))
        updated = await update_service(existing.id, update)
        return updated, False  # type: ignore[return-value]

    created = await create_service(tool_data)
    return created, True
