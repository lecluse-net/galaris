"""Exercise native pool acquisition and recycling against PostgreSQL."""

import asyncio
import os

import pytest
from sqlalchemy import text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.http.tests.test_native_http import _RUNTIME, _standalone
from core.settings import settings

REGISTRATION = "/api/auth/registration-status"
READINESS = "/api/health/ready"
WAITING_READERS = text("""
    SELECT pid FROM pg_stat_activity
    WHERE datname=current_database() AND application_name='galaris-http-read' AND wait_event_type='Lock'
    ORDER BY pid
""")


async def blocked_readers(observer: AsyncSession, count: int) -> list[int]:
    async with asyncio.timeout(3):
        while True:
            await observer.execute(text("SELECT pg_stat_clear_snapshot()"))
            readers = list(await observer.scalars(WAITING_READERS))
            if len(readers) == count:
                return readers
            await asyncio.sleep(0.02)


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_invalid_pool_configuration_precedes_database_bootstrap() -> None:
    server = await asyncio.create_subprocess_exec(
        _RUNTIME, "serve-native-http", "--bootstrap-compiled",
        env={**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": settings.POSTGRES_DB,
             "DB_POOL_TIMEOUT": "synthetic-invalid-acquisition-deadline"},
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        async with asyncio.timeout(5):
            stdout, stderr = await server.communicate()
        assert server.returncode != 0
        assert b"DB_POOL_TIMEOUT has an invalid value" in stderr
        assert b"Native DbAdmin bootstrap" not in stdout + stderr
        assert b"synthetic-invalid-acquisition-deadline" not in stdout + stderr
    finally:
        if server.returncode is None:
            server.kill()
            await server.wait()


@pytest.mark.asyncio
async def test_native_pool_bounds_wait_and_keeps_health_independent(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("DB_POOL_TIMEOUT", "1")
    async with _standalone(settings.POSTGRES_DB) as client:
        async with asyncio.TaskGroup() as requests:
            async with committed_database.begin() as blocker, committed_database() as observer:
                await blocker.execute(text("LOCK TABLE public.params IN ACCESS EXCLUSIVE MODE"))
                in_flight = [requests.create_task(client.get(REGISTRATION, timeout=8)) for _ in range(4)]
                await blocked_readers(observer, len(in_flight))
                assert (await client.get(READINESS)).json()["checks"]["database"]["status"] == "ok"
                async with asyncio.timeout(2.5):
                    saturated = await client.get(REGISTRATION)
                assert saturated.status_code == 500
                assert all(not request.done() for request in in_flight)
        assert all(request.result().status_code == 200 for request in in_flight)
        assert (await client.get(REGISTRATION)).status_code == 200


@pytest.mark.asyncio
@pytest.mark.parametrize("recycle", ["-1", "0"])
async def test_native_pool_recycles_only_when_configured(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch, recycle: str,
) -> None:
    monkeypatch.setenv("DB_POOL_RECYCLE", recycle)
    async with _standalone(settings.POSTGRES_DB) as client:
        observed: list[int] = []
        for _ in range(2):
            async with asyncio.TaskGroup() as requests:
                async with committed_database.begin() as blocker, committed_database() as observer:
                    await blocker.execute(text("LOCK TABLE public.params IN ACCESS EXCLUSIVE MODE"))
                    read = requests.create_task(client.get(REGISTRATION))
                    observed.extend(await blocked_readers(observer, 1))
            assert read.result().status_code == 200
        assert (observed[0] == observed[1]) == (recycle == "-1")
