"""Register the native Drawing Sample through the Documents format facade."""

from collections.abc import Callable

from app.document import DocumentFormatDefinition, register_document_format
from app.document.native_codecs import png_document_format
from core.native_runtime import RuntimeFeature, runtime_binary

CODE = "sample.drawing"


def definition() -> DocumentFormatDefinition:
    return png_document_format(CODE, CODE)


def register(*, available: Callable[[], bool] | None = None) -> None:
    if runtime_binary(RuntimeFeature.DOCUMENT_CODEC) is not None:
        register_document_format(definition(), available=available)
