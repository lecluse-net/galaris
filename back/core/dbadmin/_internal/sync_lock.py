"""Supervise the Rust process that holds DbAdmin's PostgreSQL advisory lock."""

import asyncio
from collections.abc import AsyncGenerator, Awaitable, Callable
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any

from loguru import logger

from core import settings
from core.database import postgres_process
from core.native_runtime import NativeProcess

from ..contracts import DbAdminFatalError


_COMMAND = "dbadmin-advisory-lock"
_RUNTIME = Path("/usr/local/bin/galaris-runtime")


def _safe(detail: str) -> str:
    password = settings.POSTGRES_PASSWORD
    return (detail.replace(password, "***") if password else detail).replace("\x00", "")[-4000:]


async def _frame(worker: NativeProcess, expected: str, timeout: float | None) -> dict[str, Any]:
    try:
        frame = await worker.receive(expected, "error", timeout=timeout)
    except TimeoutError as exc:
        raise DbAdminFatalError(f"Native {_COMMAND} timed out waiting for {expected}") from exc
    except (RuntimeError, ValueError) as exc:
        outcome = "failed"
        if worker.reader.at_eof():
            try:
                outcome = f"exited {await worker.wait()}"
            except TimeoutError:
                outcome = "closed its output without an exit status"
        raise DbAdminFatalError(f"Native {_COMMAND} {outcome} before {expected}: {_safe(str(exc))}") from exc
    if frame["kind"] == "error":
        detail = frame.get("message")
        status = await worker.wait()
        raise DbAdminFatalError(
            f"Native {_COMMAND} exited {status}: {_safe(detail) if isinstance(detail, str) else 'missing diagnostic'}"
        )
    return frame


async def _wait_for_release(worker: NativeProcess) -> None:
    await _frame(worker, "released", timeout=None)
    if (status := await worker.wait()) != 0:
        raise DbAdminFatalError(f"Native {_COMMAND} exited {status} after release")


class AdvisoryLock:
    def __init__(self, worker: NativeProcess, backend_pid: int) -> None:
        self.backend_pid = backend_pid
        self._worker = worker
        self._closed = asyncio.create_task(_wait_for_release(worker))

    async def supervise[T](self, operation: Callable[[], Awaitable[T]]) -> T:
        """Stop the active phase if its lock owner loses the PostgreSQL session."""
        async def run() -> T:
            return await operation()

        work = asyncio.create_task(run())
        try:
            done, _ = await asyncio.wait((work, self._closed), return_when=asyncio.FIRST_COMPLETED)
            if work in done and not work.cancelled() and work.exception() is not None:
                return work.result()
            if self._closed in done:
                await self._closed
                raise DbAdminFatalError("DbAdmin advisory lock was released before the update completed")
            return work.result()
        finally:
            if not work.done():
                work.cancel()
                await asyncio.gather(work, return_exceptions=True)
                if not work.cancelled() and (error := work.exception()) is not None:
                    logger.error("DbAdmin phase cleanup after losing the advisory lock failed: {}", _safe(str(error)))

    async def release(self) -> None:
        # EOF requests release. The native process also handles this when its
        # parent dies before it can enter any cleanup code.
        self._worker.writer.close()
        try:
            await asyncio.wait_for(asyncio.shield(self._closed), timeout=12)
        except TimeoutError as exc:
            raise DbAdminFatalError(f"Native {_COMMAND} did not confirm release") from exc
        finally:
            if not self._closed.done():
                self._closed.cancel()
                await asyncio.gather(self._closed, return_exceptions=True)


@asynccontextmanager
async def global_lock(timeout: float = 60, *, connect_timeout: float = 60) -> AsyncGenerator[AdvisoryLock]:
    # Keep stderr at the operator boundary for startup errors or an unexpected
    # native exit. Expected failures contain a redacted diagnostic in the frame.
    async with postgres_process(
        _RUNTIME, _COMMAND, {
            "timeout_ms": round(timeout * 1000),
            "connect_timeout_ms": round(connect_timeout * 1000),
        }, inherit_stderr=True,
    ) as worker:
        frame = await _frame(worker, "locked", timeout=connect_timeout + timeout + 20)
        pid = frame.get("backend_pid")
        if type(pid) is not int or pid <= 0:
            raise DbAdminFatalError("Native DbAdmin returned an invalid advisory-lock owner")
        lock = AdvisoryLock(worker, pid)
        failed = False
        try:
            yield lock
        except BaseException:
            failed = True
            raise
        finally:
            try:
                await lock.release()
            except Exception as exc:
                if not failed:
                    raise
                logger.error("DbAdmin advisory-lock cleanup failed: {}", _safe(str(exc)))
