"""Service descriptions shared with the compiled DbAdmin contributor."""

import json
from collections.abc import Mapping
from pathlib import Path
from typing import TypedDict, cast


class _Description(TypedDict):
    overview: str
    details: str


_CATALOGUE = cast(dict[str, _Description], json.loads(
    Path(__file__).with_name("descriptions.catalog.json").read_text(encoding="utf-8")
))
OVERVIEWS = {code: entry["overview"] for code, entry in _CATALOGUE.items()}
DESCRIPTIONS = {
    code: f"## Purpose\n\n{entry['overview']}\n\n{entry['details']}"
    for code, entry in _CATALOGUE.items()
}


def bridge_description(
    *configs: Mapping[str, object] | None,
    overview_only: bool = False,
) -> str:
    """Describe configured capabilities, or identify their previous concise default."""
    catalog = OVERVIEWS if overview_only else DESCRIPTIONS
    descriptions: list[str] = []
    for config in configs:
        service = str((config or {}).get("service") or "")
        if service == "internal":
            service = "chat"
        description = catalog.get(service, "")
        if description and description not in descriptions:
            descriptions.append(description)
    return "\n\n".join(descriptions)
