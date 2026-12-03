from collections.abc import Mapping
from dataclasses import dataclass
from typing import get_type_hints

import pytest

from app.llm import thinking_content


@dataclass(frozen=True)
class _ReasoningFrame:
    content: str
    provider_details: Mapping[str, object] | None = None


def test_reasoning_projection_annotations_can_be_resolved() -> None:
    assert get_type_hints(thinking_content)["return"] is str


@pytest.mark.parametrize(
    ("details", "expected"),
    [
        (None, "  Summary  "),
        ({"raw_content": "not a list"}, "  Summary  "),
        ({"raw_content": ["", 17]}, "  Summary  "),
        ({"raw_content": [" "]}, " "),
        ({"raw_content": [" first ", 17, "", "second "]}, " first \n\n\n\nsecond "),
    ],
)
def test_reasoning_projection_preserves_raw_fragments_or_falls_back_to_summary(
    details: Mapping[str, object] | None, expected: str,
) -> None:
    assert thinking_content(_ReasoningFrame("  Summary  ", details)) == expected
