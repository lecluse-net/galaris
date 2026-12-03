"""Adapt authorized local preview files to the Rust WebAssembly runtime."""

import asyncio
from base64 import b64encode
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Literal

from pydantic import Base64Bytes, BaseModel

from core.native_runtime import RuntimeFeature, capture_native_command, run_core_rule, runtime_binary
from core.preview import PreviewConverter, PreviewFile

from .contracts import WasmPreviewSettings


class _Validated(BaseModel):
    kind: Literal["validated"]


class _Preview(BaseModel):
    kind: Literal["preview"]
    content: Base64Bytes


def _read_source(path: Path, limit: int) -> bytes:
    with path.open("rb") as stream:
        content = stream.read(limit + 1)
    if len(content) > limit:
        raise ValueError("Preview input exceeds the plugin's declared size")
    return content


def prepare_wasm_preview(
    code: str, version: str, module: bytes, declaration: WasmPreviewSettings, *, qualified: bool = False,
) -> PreviewConverter:
    binary = runtime_binary(RuntimeFeature.PLUGIN_WASM_PREVIEW)
    if binary is None:
        raise ValueError("The WebAssembly preview runtime is unavailable")
    encoded_module = b64encode(module).decode("ascii")
    if not qualified:
        _Validated.model_validate_json(run_core_rule(
            "plugin-preview-wasm", {"kind": "validate", "module": encoded_module},
            feature=RuntimeFeature.PLUGIN_WASM_PREVIEW,
        ))

    @asynccontextmanager
    async def convert(source: PreviewFile) -> AsyncGenerator[PreviewFile, None]:
        content = await asyncio.to_thread(_read_source, source.path, declaration.max_input_bytes)
        frame = json.dumps({
            "kind": "convert", "module": encoded_module, "source": b64encode(content).decode("ascii"),
            "max_output_bytes": declaration.max_output_bytes,
        }).encode() + b"\n"
        try:
            status, stdout, stderr = await capture_native_command(
                binary, "plugin-preview-wasm", frame, env={}, timeout=5,
            )
        except TimeoutError as exc:
            raise ValueError("WebAssembly preview conversion timed out") from exc
        if status:
            raise ValueError(stderr.decode(errors="replace").strip()[:1000] or "WebAssembly preview conversion failed")
        preview = _Preview.model_validate_json(stdout)
        with TemporaryDirectory(prefix="galaris-plugin-preview-") as directory:
            target = Path(directory) / "preview.txt"
            await asyncio.to_thread(target.write_bytes, preview.content)
            yield PreviewFile(target, target.name, "text/plain")

    return PreviewConverter(
        name=code, version=version,
        accepts=lambda _media_type, name: name.lower().endswith(declaration.source_extension),
        convert=convert,
    )
