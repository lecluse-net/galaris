"""Export the compatibility names shared by Python and DbAdmin Rust."""

import json
from pathlib import Path

# Export the existing internal Python policy instead of making it public at runtime.
from .builtin_merge import MERGES, _CHAT_TOOL_RENAMES, _LEGACY_CHAT_NAMES, _LEGACY_CHAT_TOOLS  # pyright: ignore[reportPrivateUsage]
from .contracts import CHAT_CHANNEL_PARAM, MANAGEMENT_SCOPE_PARAM, VOICE_AUTO_ANSWER_PARAM
from .legacy_names import BUILTIN_TOOL_RENAMES, MERGED_TASK_TOOLS
from .legacy_names import _CODE_FUNCTIONS, _ID_FUNCTIONS  # pyright: ignore[reportPrivateUsage]


def render_tool_rename_catalog() -> str:
    from .mcp_loader import load_mcp_tools

    definitions = {_LEGACY_CHAT_NAMES.get(tool.name, tool.name): tool for tool in load_mcp_tools()}
    names = {name for routes in MERGES.values() for tools in routes.values() for name in tools}
    return json.dumps({
        "chat": _CHAT_TOOL_RENAMES,
        "builtin_retirement": {
            "management_scope_param": MANAGEMENT_SCOPE_PARAM,
            "sources": [{"code": source, "routes": destinations} for source, destinations in MERGES.items()],
            "tools": {name: {
                "approval": "ask" if name == "voice_call_start" else definitions[name].approval,
                "available": definitions[name].default_state != "disabled",
            } for name in names},
        },
        "conversation_merge": {
            "legacy_tools": _LEGACY_CHAT_TOOLS,
            "chat_channel_param": CHAT_CHANNEL_PARAM,
            "voice_auto_answer_param": VOICE_AUTO_ANSWER_PARAM,
        },
        "domains": [
            {"service": service, "names": names}
            for service, names in BUILTIN_TOOL_RENAMES.items()
        ],
        "retired_task_tools": tuple(MERGED_TASK_TOOLS),
        "persisted_arguments": {
            "service_code": sorted(_CODE_FUNCTIONS),
            "service_id": sorted(_ID_FUNCTIONS),
        },
    }, ensure_ascii=False, sort_keys=True, indent=2) + "\n"


if __name__ == "__main__":
    Path(__file__).with_name("tool_rename_catalog.json").write_text(
        render_tool_rename_catalog(), encoding="utf-8",
    )
