"""Transport for native operations that own their PostgreSQL connection."""

import json
import os
from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from pathlib import Path

from core import settings
from core.native_runtime import NativeProcess, capture_native_command, native_process


class NativePostgresError(RuntimeError):
    """A native operation failed before returning a PostgreSQL result."""


def _postgres_payload(payload: dict[str, object]) -> dict[str, object]:
    return {
        **payload,
        "database": {
            "host": settings.POSTGRES_HOST,
            "port": settings.POSTGRES_PORT,
            "database": settings.POSTGRES_DB,
            "user": settings.POSTGRES_USER,
            "password": settings.POSTGRES_PASSWORD,
            "statement_timeout_ms": settings.DB_STATEMENT_TIMEOUT_MS,
            "lock_timeout_ms": settings.DB_LOCK_TIMEOUT_MS,
        },
    }


def postgres_environment() -> dict[str, str]:
    """Forward only PostgreSQL TLS options to an isolated native command."""
    return {
        name: os.environ[name]
        for name in ("PGSSLMODE", "PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY")
        if name in os.environ
    }


@asynccontextmanager
async def postgres_process(
    binary: Path, command: str, payload: dict[str, object], *, inherit_stderr: bool = False,
    protected_environment: dict[str, str] | None = None,
) -> AsyncGenerator[NativeProcess, None]:
    environment = {**postgres_environment(), **(protected_environment or {})}
    async with native_process(binary, command, env=environment, inherit_stderr=inherit_stderr) as process:
        await process.send(_postgres_payload(payload))
        yield process


async def run_postgres_command(
    binary: str | Path, command: str, payload: dict[str, object], *, timeout: float | None = None,
    termination_grace: float = 0.0, protected_environment: dict[str, str] | None = None,
) -> bytes:
    """Pass only the requested deployment settings and redact them on failure."""
    password = settings.POSTGRES_PASSWORD
    frame = json.dumps(_postgres_payload(payload)).encode() + b"\n"
    environment = protected_environment or {}
    try:
        code, output, stderr = await capture_native_command(
            binary, command, frame, env={**postgres_environment(), **environment}, timeout=timeout,
            termination_grace=termination_grace,
        )
    except TimeoutError as exc:
        raise NativePostgresError(f"Native {command} PostgreSQL operation timed out") from exc
    if code:
        diagnostic = stderr.decode(errors="replace").strip()
        for secret in sorted({password, *environment.values()} - {""}, key=len, reverse=True):
            diagnostic = diagnostic.replace(secret, "***")
        raise NativePostgresError(
            f"Native {command} exited {code}: {diagnostic[:4000]}"
        )
    return output
