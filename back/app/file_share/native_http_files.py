"""Adapt authorized File Sharing requests to the Rust HTTP provider."""

from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

from pydantic import TypeAdapter

from core.native_runtime import NativeProcess, RuntimeFeature, native_process, run_core_rule, runtime_binary
from core.util import DEFAULT_DOWNLOAD_BYTES, copy_download

from .bridges import FileShareBridge, FileShareParamInfo
from .file_contracts import FileEntry, FileListing

_ENTRY = TypeAdapter(FileEntry)
_LISTING = TypeAdapter(FileListing)
_CHUNK_BYTES = 64 * 1024


async def _response(process: NativeProcess, *kinds: str) -> dict[str, Any]:
    frame = await process.receive(*kinds, "error", timeout=25)
    if frame["kind"] == "error":
        match frame.get("code"):
            case "not_found":
                raise FileNotFoundError("The file is unavailable on the configured service.")
            case "not_directory":
                raise NotADirectoryError("The file service does not expose this collection.")
            case "rejected":
                raise PermissionError("The configured file connection was rejected.")
            case "invalid_cursor":
                raise ValueError("Invalid file catalogue cursor.")
            case "too_large":
                raise ValueError("The resource exceeds the download byte limit.")
            case _:
                raise OSError("The configured file service did not complete the request.")
    return frame


async def _require_exit(process: NativeProcess) -> None:
    if await process.wait():
        raise OSError("The Rust file provider did not complete the request.")


async def _chunks(process: NativeProcess) -> AsyncIterator[bytes]:
    while True:
        frame = await _response(process, "chunk", "finished")
        if frame["kind"] == "finished":
            await _require_exit(process)
            return
        size = frame["size"]
        if type(size) is not int or not 1 <= size <= _CHUNK_BYTES:
            raise RuntimeError("The Rust file provider returned an invalid chunk length.")
        yield await process.reader.readexactly(size)


class NativeHttpFiles:
    def __init__(self, binary: Path, definition: str, base_url: str, token: str) -> None:
        self._binary = binary
        self._connection = {"kind": "execute", "definition": definition, "base_url": base_url, "token": token}

    async def _read_metadata(self, operation: dict[str, object], kind: str) -> dict[str, Any]:
        async with native_process(self._binary, "file-provider") as process:
            await process.send({**self._connection, "operation": operation})
            frame = await _response(process, kind)
            await _require_exit(process)
            return frame

    async def resource_info(self, path: str, *, include_sha256: bool = False) -> FileEntry:
        return _ENTRY.validate_python((await self._read_metadata({"kind": "info", "path": path}, "entry"))["entry"])

    async def resource_list(self, path: str, *, recursive: bool, limit: int) -> FileListing:
        return await self.resource_list_page(path, recursive=recursive, limit=limit)

    async def resource_list_page(
        self, path: str, *, recursive: bool, limit: int, cursor: str | None = None,
    ) -> FileListing:
        frame = await self._read_metadata(
            {"kind": "list", "path": path, "recursive": recursive, "limit": limit, "cursor": cursor}, "listing",
        )
        return _LISTING.validate_python(frame["listing"])

    async def download_to(
        self, remote: str, dest: Path, *, target: str = "", max_bytes: int = DEFAULT_DOWNLOAD_BYTES,
    ) -> int:
        async with native_process(self._binary, "file-provider") as process:
            await process.send({
                **self._connection, "operation": {"kind": "download", "path": remote, "max_bytes": max_bytes},
            })
            return await copy_download(_chunks(process), dest, max_bytes=max_bytes)

    async def upload_from(self, src: Path, filename: str, *, target: str = "") -> str:
        raise PermissionError("The configured file provider is read-only.")


def prepare_native_http_files(code: str, label: str, asset: bytes) -> FileShareBridge:
    binary = runtime_binary(RuntimeFeature.PLUGIN_FILE_PROVIDER)
    if binary is None:
        raise ValueError("The Rust file provider is unavailable.")
    definition = asset.decode("utf-8")
    run_core_rule(
        "file-provider", {"kind": "validate", "definition": definition}, feature=RuntimeFeature.PLUGIN_FILE_PROVIDER,
    )
    return FileShareBridge(
        service=code, label=label, params=(FileShareParamInfo(key="token", label="Token", type="password"),),
        build=lambda base_url, params: NativeHttpFiles(binary, definition, base_url, params["token"]),
        writable=False, indexing_modes=("excluded",),
    )
