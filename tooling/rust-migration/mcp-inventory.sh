#!/usr/bin/env bash
# Run against the development Python backend mounted from this checkout.
# Default to verification. Only --write replaces Rust's metadata snapshot.
set -euo pipefail
cd "$(dirname "$0")/../.."
case "${1:---check}" in
    --check|--write) ;;
    *) echo "usage: $0 [--check|--write]" >&2; exit 2 ;;
esac
target=back-rust/src/app/services/inventory_router/definitions.json
temporary=$(mktemp "$target.XXXXXXXX")
trap 'rm -f "$temporary"' EXIT
docker exec -i "${BACK_CONTAINER:-galaris-back}" python - > "$temporary" <<'PY'
import importlib
import json

import modules
from app.services.catalog import _bounded_parameters_schema
from app.services.mandatory_services import (
    AGENT_DISCOVERY_TOOLS,
    AUTO_CONNECTED_INTEGRATED_SERVICE_CODES,
    DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES,
    INTEGRATED_SERVICE_CODES,
    SERVICE_DISCOVERY_TOOLS,
    SPECIALIST_MEDIA_TOOLS,
)
from app.services.mcp_loader import (
    BUILTIN_CONVERSATION_TOOLS,
    McpToolDefinition,
    _SCOPE_FILTERED_PROCESS_TOOLS,
    _native_tool_template,
    load_mcp_tools,
)


def export(tool: McpToolDefinition) -> dict[str, object]:
    service, name = tool.service_code, tool.name
    conversation_owner = "chat" if service == "messenger" else service
    admin = (
        (service == "agent" and name not in AGENT_DISCOVERY_TOOLS)
        or (service == "service" and name not in SERVICE_DISCOVERY_TOOLS)
        or (service == "process" and name in _SCOPE_FILTERED_PROCESS_TOOLS)
    )
    return {
        "work": tool.work_enabled,
        "schema": _bounded_parameters_schema(_native_tool_template(tool).parameters),
        "effect": tool.effect_descriptor.model_dump(mode="json") if tool.effect_descriptor else None,
        "service": service,
        "name": name,
        "description": tool.description,
        "default": tool.default_state,
        "conversation": tool.conversation_policy != "forbidden",
        "enabled": name in BUILTIN_CONVERSATION_TOOLS.get(conversation_owner, ()),
        "requires": sorted(tool.required_capabilities),
        "admin": admin,
        "media": name in SPECIALIST_MEDIA_TOOLS,
        "available_when": tool.available_when.__name__ if tool.available_when else None,
    }


def connection_default(code: str) -> str:
    if code in DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES:
        return "active"
    if code in AUTO_CONNECTED_INTEGRATED_SERVICE_CODES:
        return "inactive"
    return "manual"


# The runtime tolerates ImportError for optional MCP modules. A build artifact
# must never silently drop declarations when a transitive import breaks.
for module in modules.MODULES:
    path = f"{module}.mcp"
    if importlib.util.find_spec(path) is not None:
        importlib.import_module(path)

tools = sorted(load_mcp_tools(), key=lambda item: (item.service_code, item.name))
if not tools or len(tools) != len({(tool.service_code, tool.name) for tool in tools}):
    raise ValueError("Missing or duplicate native MCP declarations")
payload = {
    "defaults": {code: connection_default(code) for code in sorted(INTEGRATED_SERVICE_CODES)},
    "tools": [export(tool) for tool in tools],
}
print(json.dumps(payload, ensure_ascii=False, allow_nan=False, indent=2))
PY
if [[ ${1:-} == --write ]]; then
    chmod 644 "$temporary"
    mv "$temporary" "$target"
else
    diff -u "$target" "$temporary"
fi
