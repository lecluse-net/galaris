"""HTTPX byte streams backed by the packaged Rust HTTP client."""

import asyncio
import json
from collections.abc import AsyncIterator
from pathlib import Path
from typing import cast

import anyio
import httpx2 as httpx
from pydantic import BaseModel, Field

from .native_runtime import kill_native_process, stop_native_process


_HEADER_LIMIT = 256 * 1024
_BODY_LIMIT = 16 * 1024 * 1024
_ERRORS: dict[str, type[httpx.TransportError]] = {
    "connect-timeout": httpx.ConnectTimeout,
    "read-timeout": httpx.ReadTimeout,
    "connect-error": httpx.ConnectError,
    "read-error": httpx.ReadError,
}


class _ResponseHead(BaseModel):
    status: int = Field(ge=100, le=599)
    headers: list[tuple[str, list[int]]]


class _ResponseStream(httpx.AsyncByteStream):
    def __init__(
        self, transport: "NativeHttpTransport", process: asyncio.subprocess.Process, request: httpx.Request,
        read_lock: asyncio.Lock,
    ) -> None:
        self._transport, self._process, self._request = transport, process, request
        self._read_lock = read_lock

    async def __aiter__(self) -> AsyncIterator[bytes]:
        reader = self._process.stdout
        assert reader is not None
        try:
            while True:
                async with self._read_lock:
                    chunk = await reader.read(8192)
                if not chunk:
                    break
                yield chunk
            if await self._process.wait():
                raise httpx.ReadError("The Rust HTTP response ended prematurely.", request=self._request)
        finally:
            await self.aclose()

    async def aclose(self) -> None:
        await self._transport.finish(self._process)


def _origin(url: httpx.URL) -> tuple[str, str, int]:
    return url.scheme, url.host, url.port or (443 if url.scheme == "https" else 80)


class NativeHttpTransport(httpx.AsyncBaseTransport):
    """Keep redirects, authentication and protocol handling with the caller."""

    def __init__(self, binary: Path, endpoint: httpx.URL) -> None:
        self._binary = binary
        self._origin = _origin(endpoint)
        self._active: dict[asyncio.subprocess.Process, asyncio.Lock] = {}
        self._closed = False

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        origin = _origin(request.url)
        upgrade = self._origin == ("http", origin[1], 80) and origin == ("https", origin[1], 443)
        if (self._closed or (origin != self._origin and not upgrade)
                or request.url.userinfo or request.url.fragment):
            raise httpx.ConnectError("The HTTP request is outside the configured connection.", request=request)
        body = await request.aread()
        if len(body) > _BODY_LIMIT:
            raise httpx.WriteError("The HTTP request body exceeds the runtime limit.", request=request)
        timeouts = httpx.Timeout(**request.extensions.get("timeout", {
            "connect": 10.0, "read": 300.0, "write": 10.0, "pool": None,
        }))
        frame = json.dumps({
            "method": request.method, "url": str(request.url), "body_length": len(body),
            "headers": [(name.decode("ascii"), list(value)) for name, value in request.headers.raw],
            "connect_timeout": timeouts.connect, "read_timeout": timeouts.read,
        }).encode() + b"\n"
        if len(frame) > _HEADER_LIMIT:
            raise httpx.WriteError("The HTTP request headers exceed the runtime limit.", request=request)
        process = await asyncio.create_subprocess_exec(
            str(self._binary), "http-transfer", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL, env={}, limit=_HEADER_LIMIT,
        )
        read_lock = asyncio.Lock()
        self._active[process] = read_lock
        handed_off = False
        try:
            if self._closed:
                raise httpx.ConnectError("The HTTP client was closed.", request=request)
            writer, reader = process.stdin, process.stdout
            assert writer is not None and reader is not None
            async with asyncio.timeout(timeouts.write):
                writer.write(frame)
                writer.write(body)
                await writer.drain()
                writer.close()
            async with read_lock:
                raw: object = json.loads(await reader.readline())
            error = cast(dict[str, object], raw).get("error") if isinstance(raw, dict) else None
            if isinstance(error, str) and error in _ERRORS:
                raise _ERRORS[error]("The Rust HTTP client could not open the response.", request=request)
            head = _ResponseHead.model_validate(raw)
            response = httpx.Response(
                head.status, request=request, headers=[(name.encode("ascii"), bytes(value)) for name, value in head.headers],
                stream=_ResponseStream(self, process, request, read_lock),
            )
            handed_off = True
            return response
        except TimeoutError as exc:
            raise httpx.WriteTimeout("Writing the request to the Rust HTTP client timed out.", request=request) from exc
        except (ValueError, BrokenPipeError, ConnectionResetError) as exc:
            raise httpx.ReadError("The Rust HTTP client returned an incomplete response.", request=request) from exc
        finally:
            if not handed_off:
                await self.finish(process)

    async def finish(self, process: asyncio.subprocess.Process) -> None:
        if (read_lock := self._active.pop(process, None)) is not None:
            kill_native_process(process)
            with anyio.CancelScope(shield=True):
                async with read_lock:
                    await stop_native_process(process)

    async def aclose(self) -> None:
        self._closed = True
        for process in tuple(self._active):
            await self.finish(process)
