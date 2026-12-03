"""Reusable bounded connections to the native PostgreSQL commands."""

import asyncio
from collections.abc import Awaitable, Callable
from contextlib import AsyncExitStack
from pathlib import Path

import anyio

from .native import NativePostgresError, postgres_process
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary, runtime_supports

StartupPayload = Callable[[Path], dict[str, object]]


class _Lane:
    def __init__(self, binary: Path, command: str, startup: StartupPayload | None) -> None:
        self.binary = binary
        self.command = command
        self.startup = startup
        self.stack = AsyncExitStack()
        self.process: NativeProcess | None = None

    async def close(self) -> None:
        self.process = None
        with anyio.CancelScope(shield=True):
            await self.stack.aclose()

    async def exchange[T](
        self, request: dict[str, object], decode: Callable[[NativeProcess], Awaitable[T]],
        body: bytes,
    ) -> T:
        try:
            if self.process is None:
                self.process = await self.stack.enter_async_context(
                    postgres_process(self.binary, self.command, self.startup(self.binary) if self.startup else {}),
                )
                ready = await self.process.receive("ready", "error", timeout=15)
                if ready["kind"] == "error":
                    raise NativePostgresError(str(ready["message"]))
            async with asyncio.timeout(30):
                await self.process.send(request)
                if body:
                    self.process.writer.write(body)
                    await self.process.writer.drain()
                return await decode(self.process)
        except BaseException:
            # Never reuse a pipe after cancellation or an unknown outcome.
            await self.close()
            raise


class _Pool:
    def __init__(self, binary: Path, command: str, capacity: int, startup: StartupPayload | None) -> None:
        self.binary = binary
        self.ready: asyncio.LifoQueue[_Lane] = asyncio.LifoQueue(capacity)
        self.lanes = [_Lane(binary, command, startup) for _ in range(capacity)]
        self.closed = False
        self.active = 0
        self.drained = asyncio.Event()
        self.drained.set()
        for lane in self.lanes:
            self.ready.put_nowait(lane)

    async def call[T](
        self, request: dict[str, object], decode: Callable[[NativeProcess], Awaitable[T]], body: bytes,
    ) -> T | None:
        lane = await self.ready.get()
        try:
            if self.closed:
                return None
            self.active += 1
            self.drained.clear()
            try:
                return await lane.exchange(request, decode, body)
            finally:
                self.active -= 1
                if self.active == 0:
                    self.drained.set()
        finally:
            self.ready.put_nowait(lane)

    async def close(self) -> None:
        # Leave the queue to its waiters so they can observe that it closed.
        self.closed = True
        with anyio.CancelScope(shield=True):
            await self.drained.wait()
            await asyncio.gather(*(lane.close() for lane in self.lanes))


class NativePostgresCommand:
    def __init__(self, command: str, feature: RuntimeFeature, capacity: int = 4,
                 *, startup: StartupPayload | None = None) -> None:
        self.command = command
        self.feature = feature
        self.capacity = capacity
        self.startup = startup
        self.pool: _Pool | None = None

    def supported(self, feature: RuntimeFeature | None = None) -> bool:
        required = feature if feature is not None else self.feature
        return (self.pool is not None and runtime_supports(self.pool.binary, required)) or runtime_binary(required) is not None

    def start(self) -> None:
        if self.pool is None and (binary := runtime_binary(self.feature)) is not None:
            self.pool = _Pool(binary, self.command, self.capacity, self.startup)

    async def stop(self) -> None:
        pool, self.pool = self.pool, None
        if pool is not None:
            await pool.close()

    async def call[T](
        self, request: dict[str, object], decode: Callable[[NativeProcess], Awaitable[T]], *, body: bytes = b"",
        feature: RuntimeFeature | None = None,
    ) -> T:
        required = feature if feature is not None else self.feature
        if (self.pool is not None and runtime_supports(self.pool.binary, required)
                and (response := await self.pool.call(request, decode, body)) is not None):
            return response
        binary = runtime_binary(required)
        if binary is None:
            raise RuntimeError(f"The native {self.command} runtime is unavailable.")
        lane = _Lane(binary, self.command, self.startup)
        try:
            return await lane.exchange(request, decode, body)
        finally:
            await lane.close()


async def committed_native_write[T](operation: Callable[[], Awaitable[T]]) -> T:
    """Keep the request alive until its durable ACK, even on caller cancellation."""
    async def writer() -> T:
        return await operation()

    task = asyncio.create_task(writer())
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        with anyio.CancelScope(shield=True):
            # A second Task.cancel() does not respect an AnyIO cancel scope.
            # Still retain the transaction's outcome before caller cleanup.
            while not task.done():
                try:
                    await asyncio.shield(task)
                except asyncio.CancelledError:
                    continue
            if not task.cancelled():
                task.result()
        raise
