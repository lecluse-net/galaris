"""Coexistence adapter for the SQLx PostgreSQL LISTEN session."""

from collections.abc import AsyncGenerator
from pathlib import Path

from sqlalchemy.engine import URL

from core import settings
from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .native import NativePostgresError, postgres_environment


def postgres_notification_stream(url: URL, channel: str) -> AsyncGenerator[str | None] | None:
    """Return payloads from one session, preceded by a readiness marker.

    The caller must reconcile when ready and reconnect on disconnection.
    Return None on an old image or a URL that requires driver-specific options.
    """
    binary = runtime_binary(RuntimeFeature.POSTGRES_NOTIFICATIONS)
    if binary is None or url.query or not (url.host and url.database and url.username) or url.password is None:
        return None
    return _listen(binary, channel, {
        "host": url.host,
        "port": url.port if url.port is not None else 5432,
        "database": url.database,
        "user": url.username,
        "password": url.password,
        "statement_timeout_ms": settings.DB_STATEMENT_TIMEOUT_MS,
        "lock_timeout_ms": settings.DB_LOCK_TIMEOUT_MS,
    })


async def _listen(binary: Path, channel: str, database: dict[str, object]) -> AsyncGenerator[str | None]:
    async with native_process(binary, "postgres-listen", env=postgres_environment()) as process:
        await process.send({"database": database, "channel": channel})
        ready = await process.receive("ready", "error", timeout=5)
        if ready["kind"] == "error":
            raise NativePostgresError("Native PostgreSQL LISTEN registration failed")
        # A commit during installation of LISTEN might not produce a message.
        yield None
        while True:
            frame = await process.receive("notification", "error", timeout=None)
            if frame["kind"] == "error":
                raise NativePostgresError("Native PostgreSQL LISTEN disconnected")
            payload: object = frame.get("payload")
            if frame.get("channel") != channel or not isinstance(payload, str):
                raise NativePostgresError("Invalid PostgreSQL notification frame")
            yield payload
