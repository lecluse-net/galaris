"""Project reasoning text without changing native history or opaque metadata."""

from collections.abc import Mapping
from typing import Protocol, cast


class _ReasoningFrame(Protocol):
    @property
    def content(self) -> str: ...

    @property
    def provider_details(self) -> Mapping[str, object] | None: ...


def thinking_content(part: _ReasoningFrame) -> str:
    """Prefer available raw reasoning; a summary must not hide a generating loop."""
    raw = (part.provider_details or {}).get("raw_content")
    if isinstance(raw, list):
        blocks = [value for value in cast(list[object], raw) if isinstance(value, str)]
        if any(blocks):
            return "\n\n".join(blocks)
    return part.content
