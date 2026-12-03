"""Export the initial assistant's build-time asset from the live declarations."""

import json
from pathlib import Path

from app.agent.avatars import normalize_avatar


ROOT = Path(__file__).parents[1] / "app" / "agent"
SOURCE = ROOT / "assets" / "galaris.jpg"
PORTRAIT = ROOT / "assets" / "galaris-avatar.jpg"
CATALOG = ROOT / "default_seed.json"


def build_catalog() -> str:
    from app.messenger import facade as messenger
    from app.services.builtin_merge import FAMILY_MERGES, MERGES
    from app.services.mandatory_services import AUTO_CONNECTED_INTEGRATED_SERVICE_CODES
    from app.services.mcp_loader import mcp_tool_names_by_service_code

    tools = mcp_tool_names_by_service_code()
    return json.dumps(
        {
            "connected_services": sorted(AUTO_CONNECTED_INTEGRATED_SERVICE_CODES | {"topic"}),
            "legacy_services": sorted({*MERGES, *FAMILY_MERGES, "conversation"}),
            "messenger_availability": {spec.kind: spec.availability for spec in messenger.all_specs()},
            "tools": {name: sorted(set(functions)) for name, functions in tools.items()},
        },
        sort_keys=True,
        indent=2,
    ) + "\n"


if __name__ == "__main__":
    CATALOG.write_text(build_catalog(), encoding="utf-8")
    PORTRAIT.write_bytes(normalize_avatar(SOURCE.read_bytes()))
