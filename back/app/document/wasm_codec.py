"""Adapt a bounded WebAssembly codec to the Documents format contract."""

from typing import Literal

from pydantic import BaseModel

from core.native_runtime import RuntimeFeature, run_core_rule

from .formats import DocumentFormatDefinition


class _Extracted(BaseModel):
    kind: Literal["extracted"]
    text: str


def _reject_text(_: str) -> None:
    raise ValueError("This document format requires binary source bytes")


def prepare_wasm_document_format(
    code: str, provider: str, version: int, module: bytes, initial: bytes, *,
    media_type: str, source_extension: str, max_input_bytes: int, max_text_bytes: int, qualified: bool = False,
) -> DocumentFormatDefinition:
    def inspect(source: bytes, kind: Literal["validate", "extract"]) -> bytes:
        if len(source) > max_input_bytes:
            raise ValueError("Document source exceeds the codec's declared byte limit")
        try:
            return run_core_rule(
                "plugin-document-wasm", {
                    "kind": kind, "module_bytes": len(module), "input_bytes": len(source),
                    "max_input_bytes": max_input_bytes, "max_text_bytes": max_text_bytes,
                }, feature=RuntimeFeature.PLUGIN_WASM_DOCUMENT, binary_inputs=(module, source),
            )
        except RuntimeError as exc:
            raise ValueError(str(exc)) from exc

    def validate(source: bytes) -> None:
        # Registration passes the exact immutable starter checked by the Rust
        # registry. Other inputs still go through the codec.
        if qualified and source is initial:
            return
        inspect(source, "validate")

    def extract(source: bytes) -> str:
        return _Extracted.model_validate_json(inspect(source, "extract")).text

    if not qualified:
        # Compatibility for a caller without the registry's native preparation.
        extract(initial)
    return DocumentFormatDefinition(
        code=code, provider=provider, version=version, media_type=media_type, initial_content="",
        icon="description", storage_kind="file", initial_binary=initial, validate=_reject_text,
        validate_binary=validate, extract=lambda _: "", extract_binary=extract,
        surfaces=frozenset({"editor", "import", "native_export"}), import_extensions=(source_extension,),
    )
