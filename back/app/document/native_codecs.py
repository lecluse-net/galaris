"""Adapt native document codecs to the current Documents host."""

from functools import cache
from typing import Any, Literal

from pydantic import Base64Bytes, BaseModel, JsonValue, TypeAdapter

from core.native_runtime import RuntimeFeature, run_core_rule

from .formats import DocumentFormatDefinition, DocumentRevisionRegion

_MAX_PNG_BYTES = 8 * 1024 * 1024
_COMPARISON = TypeAdapter(dict[str, JsonValue])


class _SignedCodec(BaseModel):
    codec: Literal["png"]


class _Initial(BaseModel):
    content: Base64Bytes


def _call(payload: dict[str, Any], *inputs: bytes) -> bytes:
    if any(len(content) > _MAX_PNG_BYTES for content in inputs):
        raise ValueError("PNG exceeds the drawing size limit")
    try:
        return run_core_rule("document-codec", payload, feature=RuntimeFeature.DOCUMENT_CODEC, binary_inputs=inputs)
    except RuntimeError as exc:
        raise ValueError(str(exc)) from exc


@cache
def _empty_drawing() -> bytes:
    return _Initial.model_validate_json(_call({"kind": "initial"})).content


def _reject_text(_: str) -> None:
    raise ValueError("Drawings use PNG bytes")


def _validate_png(content: bytes) -> None:
    _call({"kind": "validate", "size": len(content)}, content)


def _compare_drawings(before: bytes, after: bytes, region: DocumentRevisionRegion | None) -> dict[str, JsonValue]:
    return _COMPARISON.validate_json(_call({
        "kind": "compare", "before_size": len(before), "after_size": len(after),
        "region": region.model_dump(mode="json") if region is not None else None,
    }, before, after))


def png_document_format(code: str, provider: str, version: int = 1) -> DocumentFormatDefinition:
    return DocumentFormatDefinition(
        code=code, provider=provider, version=version, media_type="image/png",
        storage_kind="file", icon="brush", initial_content="", initial_binary=_empty_drawing(),
        validate=_reject_text, validate_binary=_validate_png, extract=lambda _: "",
        surfaces=frozenset({"editor", "preview", "pdf", "native_export", "import"}),
        import_extensions=(".png",), compare_revisions=_compare_drawings,
    )


def prepare_native_document_format(
    code: str, provider: str, version: int, definition: bytes,
) -> DocumentFormatDefinition:
    _SignedCodec.model_validate_json(_call({"kind": "describe", "definition": definition.decode("utf-8")}))
    return png_document_format(code, provider, version)
