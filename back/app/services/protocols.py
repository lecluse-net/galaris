"""Mail and Calendar protocols supply ordinary, inherited connection parameters."""

from contextvars import ContextVar, Token
from collections.abc import Collection, Callable, Awaitable
from functools import lru_cache
import json
from pathlib import Path
from typing import Any, Literal, cast
import re
from pydantic import BaseModel, ConfigDict, Field


class ProtocolConfig(BaseModel):
    """Presence enables the protocol; credentials remain connection-owned."""

    model_config = ConfigDict(extra="forbid")
    settings: dict[str, str] = Field(default_factory=dict[str, str])
    param_map: dict[str, str] = Field(default_factory=dict[str, str])


_protocol_connection: ContextVar[tuple[str, int, int] | None] = ContextVar("protocol_connection", default=None)
_resource_resolvers: dict[str, Callable[[int, int], Awaitable[int]]] = {}


def register_protocol_resource_resolver(protocol: str, resolver: Callable[[int, int], Awaitable[int]]) -> None:
    _resource_resolvers[protocol] = resolver


def bind_protocol_connection(protocol: str, agent_id: int, connection_id: int) -> Token[tuple[str, int, int] | None]:
    return _protocol_connection.set((protocol, agent_id, connection_id))


def reset_protocol_connection(token: Token[tuple[str, int, int] | None]) -> None:
    _protocol_connection.reset(token)


def current_protocol_connection(protocol: str, agent_id: int) -> int | None:
    value = _protocol_connection.get()
    return value[2] if value and value[:2] == (protocol, agent_id) else None


async def resolve_protocol_connection(agent_id: int, protocol: Literal["mail", "calendar", "rest"], requested: int | None = None,
                                      resource_id: int | None = None, *, native_only: bool = False,
                                      service_code: str | None = None, account_email: str | None = None) -> int:
    from app.connection import connection_service
    from .service import get_service_by_id

    candidates: list[int] = []
    native: list[int] = []
    if service_code is not None:
        from app.connection.facade import resolve_service_connection
        from .contracts import ToolCallRejectedError

        try:
            selected = (await resolve_service_connection(agent_id, service_code, account_email=account_email)).id
            if requested is not None and selected != requested:
                raise ValueError("The selected Service does not match the bound account.")
            requested = selected
        except ValueError as exc:
            raise ToolCallRejectedError(str(exc)) from exc
    elif account_email is not None or protocol == "rest":
        raise ValueError("Supply the service_code from the tool description or services_list.")
    if resource_id is not None and protocol in _resource_resolvers:
        resource_connection = await _resource_resolvers[protocol](agent_id, resource_id)
        if requested is not None and requested != resource_connection:
            raise PermissionError("The resource is unavailable through the selected connection")
        requested = resource_connection
    providers: list[str] = []
    for connection in await connection_service.get_connections_by_agent(agent_id):
        if not connection.active or requested is not None and connection.id != requested:
            continue
        tool = await get_service_by_id(connection.service_id)
        if native_only and (tool is None or tool.code != protocol):
            continue
        if tool is not None and (getattr(tool, protocol) is not None or protocol == "calendar" and tool.code == "calendar"):
            candidates.append(connection.id)
            if tool.code == "calendar" and protocol == "calendar":
                native.append(connection.id)
            if protocol == "calendar":
                providers.append(tool.code)
    if requested is None and len(native) == 1:
        return native[0]
    if len(candidates) != 1:
        if protocol == "mail":
            from .contracts import ToolCallRejectedError

            raise ToolCallRejectedError(
                "Select one exact active mail connection using service_code from services_list. "
                "For several accounts of the same Service, also supply account_email."
            )
        choices = "; ".join(providers[:50])
        raise ValueError(f"Select one exact active {protocol} connection using service_code" +
                         (f". Available providers: {choices}" if choices else ""))
    return candidates[0]


@lru_cache(maxsize=1)
def _protocol_catalogue() -> dict[str, Any]:
    source = Path(__file__).with_name("protocol_parameters.json")
    return cast(dict[str, Any], json.loads(source.read_text(encoding="utf-8")))


def protocol_parameters(protocol: str) -> dict[str, dict[str, Any]]:
    source = _protocol_catalogue()["mail" if protocol == "mail" else "calendar"]["parameters"]
    definitions: dict[str, dict[str, Any]] = {}
    for order, entry in enumerate(source):
        name = entry["name"]
        prefix = "services.connectionParam"
        definitions[name] = {
            "type": entry["type"], "required": entry["required"], "default": entry["default"],
            "builtin": True, "order": order, "label": f"{prefix}Labels.{name}",
            "description": f"{prefix}Descriptions.{protocol}.{name}",
            "options": [{"value": option, "label": f"{prefix}Options.{protocol}.{name}.{option}"}
                        for option in entry.get("options", ())],
            **({"widget": entry["widget"]} if "widget" in entry else {}),
        }
    return definitions


def protocol_parameter_bindings(protocol: str) -> dict[str, dict[str, Any]]:
    """Technical roles reference typed connection parameters, never literal credentials."""
    source = _protocol_catalogue().get(protocol)
    if source is None:
        return {}
    definitions = protocol_parameters(protocol)
    return {
        entry["role"]: {
            "parameter": entry["parameter"], "legacy_parameter": entry["legacy_parameter"],
            "label": f"services.connectionParamLabels.{entry['role']}",
            **({"section": f"services.protocolSections.{entry['section']}"} if "section" in entry else {}),
            "definition": {**definitions[entry["legacy_parameter"]],
                **({"label": "services.connectionParamLabels.login", "description": ""}
                   if entry.get("login_label") else {})},
        }
        for entry in source["bindings"]
    }


def referenced_protocol_params(*configs: object, mcp_config: dict[str, Any] | None = None) -> set[str]:
    """Keep a protocol parameter while another active protocol still references it."""
    names: set[str] = set()
    def visit(value: object, *, literal_names: bool) -> None:
        if isinstance(value, str):
            if literal_names:
                names.add(value)
            names.update(re.findall(r"\$\{connection:([^}]+)\}", value))
        elif isinstance(value, dict):
            for child in cast(dict[object, object], value).values():
                visit(child, literal_names=literal_names)
        elif isinstance(value, list):
            for child in cast(list[object], value):
                visit(child, literal_names=literal_names)
    for config in configs:
        visit(config, literal_names=True)
    if mcp_config:
        # MCP literals are values unless a field explicitly names a Connection parameter.
        # In particular, Basic login/password defaults are inactive for an open MCP.
        visit(mcp_config, literal_names=False)
        auth = cast(dict[str, Any], mcp_config.get("auth") or {})
        if auth.get("type") == "basic":
            names.update((auth.get("login_param", "login"), auth.get("password_param", "password")))
        if (auth.get("type") in ("bearer", "header") or (auth.get("type") != "oauth" and auth.get("url_param"))) and (param := auth.get("param")):
            names.add(param)
    return names


def with_protocol_params(schema: dict[str, Any], *, mail: ProtocolConfig | None, calendar: ProtocolConfig | None,
                         preserve: Collection[str] = ()) -> dict[str, Any]:
    params = dict(schema.get("params") or {})
    original = dict(params)
    for protocol, config in (("mail", mail), ("calendar", calendar)):
        definitions = protocol_parameters(protocol)
        owned_descriptions = {definition["description"] for definition in definitions.values()}
        for name, definition in list(params.items()):
            if definition.get("builtin") and definition.get("description") in owned_descriptions and name not in preserve:
                params.pop(name)
        if config is not None:
            bindings = protocol_parameter_bindings(protocol)
            bound_names = {binding["legacy_parameter"] for binding in bindings.values()}
            fixed = {name: definition for name, definition in definitions.items() if name not in bound_names}
            if config.settings:
                from app.connection.facade import validate_param_value
                if set(config.settings) - set(fixed):
                    raise ValueError(f"Unknown {protocol} Service setting")
                for name, definition in fixed.items():
                    value = config.settings.get(name, str(definition.get("default") or ""))
                    if definition["required"] and not value.strip():
                        raise ValueError(f"{protocol} requires Service setting {name}")
                    if value:
                        validate_param_value(definition["type"], value)
                        choices = cast(list[dict[str, str]], definition.get("options") or [])
                        if choices and value not in {option["value"] for option in choices}:
                            raise ValueError(f"Invalid {protocol} Service setting {name}")
            for name, definition in definitions.items():
                if name in bound_names or config.settings:
                    continue
                # Empty legacy configurations retain their original connection contract.
                if protocol == "mail" and name == "poll_interval_s":
                    previous = original.get(name, {})
                    if previous.get("builtin") and previous.get("description") == definition["description"]:
                        definition = {**definition, "default": previous.get("default", definition["default"])}
                params[name] = definition
            mapping = config.param_map
            if protocol == "calendar":
                # Retired execution switches have no effect, including on older Services.
                retired = {"access_mode", "trigger_on_start", "trigger_on_alarm", "action_kind",
                           "process_workflow_id", "action_instructions"}
                mapping = {name: value for name, value in mapping.items() if name not in retired}
            if set(mapping) - set(bindings):
                raise ValueError(f"Unknown {protocol} connection parameter role")
            used: dict[str, tuple[str, str]] = {}
            for role, binding in bindings.items():
                if protocol == "calendar" and not mapping:
                    # Older providers own CalendarFeed records, not source parameters.
                    continue
                if role == "poll_interval_minutes" and not mapping.get(role):
                    # Mail Services may continue using their previously saved seconds interval.
                    continue
                target = mapping.get(role, str(binding["legacy_parameter"]) if not config.settings and not mapping else "")
                if not target and not binding["definition"]["required"]:
                    continue
                if not target.strip() or len(target) > 100:
                    raise ValueError(f"Invalid {protocol} connection parameter reference")
                definition = binding["definition"]
                signature = (str(definition["type"]), str(definition.get("widget") or ""))
                if target in used and used[target] != signature:
                    raise ValueError(f"Incompatible {protocol} roles cannot share a connection parameter")
                used[target] = signature
                current = params.get(target) or original.get(target)
                if current is None and (config.settings or config.param_map):
                    raise ValueError(f"{protocol} maps {role} to unknown connection parameter {target}")
                if current and current.get("type", "string") != definition["type"]:
                    raise ValueError(f"{protocol} parameter {role} must reference a {definition['type']} connection parameter")
                if current and current.get("widget") and current["widget"] != definition.get("widget", ""):
                    raise ValueError("Incompatible Mail connection parameter widget")
                params.setdefault(target, dict(definition))
                if definition.get("widget"):
                    params[target] = {**params[target], "widget": definition["widget"]}
        else:
            for name, definition in definitions.items():
                if name in preserve:
                    # Editors omit software-owned definitions on a full save.
                    # Another protocol still needs the same secret typing.
                    params.setdefault(name, definition)
                elif params.get(name, {}).get("description") == definition["description"]:
                    params.pop(name)
    return {**schema, "params": params}
