"""Verify the frozen cross-language editorial corpus against the existing runtime."""

import json
from pathlib import Path
from typing import Literal, NotRequired, TypedDict, cast

import pytest

from app.memory.safety import redact_secrets
from core.util.rich_text import (
    ContentProfile,
    RichTextError,
    convert_legacy_to_html,
    convert_to_html,
    normalize_html,
    visible_text,
)


class _Case(TypedDict):
    id: str
    operation: Literal["convert", "normalize", "legacy_markdown", "visible", "redact"]
    source: str
    media_type: NotRequired[str]
    profile: NotRequired[ContentProfile]
    expected: dict[str, object]


class _Corpus(TypedDict):
    contract: str
    reference: dict[str, str]
    cases: list[_Case]


_PATH = Path(__file__).resolve().parents[1] / "core/util/tests/editorial_runtime_parity.json"
_CASES = cast(_Corpus, json.loads(_PATH.read_text(encoding="utf-8")))["cases"]


def _observe(case: _Case) -> dict[str, object]:
    operation, source = case["operation"], case["source"]
    profile = case.get("profile", "rich-text")
    if operation == "redact":
        result = redact_secrets(source)
        if result is not None:
            assert redact_secrets(result) == result
        return {"text": result}
    try:
        if operation == "visible":
            return {"text": visible_text(source), "text_with_links": visible_text(source, include_link_targets=True)}
        warnings: tuple[str, ...] = ()
        if operation == "normalize":
            html = normalize_html(source, profile=profile)
        elif operation == "convert":
            html = convert_to_html(source, case["media_type"], profile=profile)
        else:
            html, warnings = convert_legacy_to_html(source, "text/markdown", profile=profile)
        assert normalize_html(html, profile=profile) == html
        return {
            "html": html,
            "text": visible_text(html),
            "text_with_links": visible_text(html, include_link_targets=True),
            "warnings": list(warnings),
        }
    except RichTextError as error:
        return {"error": type(error).__name__, "message": str(error)}


@pytest.mark.parametrize("case", _CASES, ids=[case["id"] for case in _CASES])
def test_frozen_editorial_contract(case: _Case) -> None:
    # Bytes are material: content hashes, projection revisions and search
    # fingerprints cannot change just because the implementation moved to Rust.
    assert _observe(case) == case["expected"]
