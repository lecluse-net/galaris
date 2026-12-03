"""Qualify the mounted native Socket.IO server against real committed User data."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import AsyncExitStack, asynccontextmanager, suppress
import os

import httpx
import pytest
from sqlalchemy import select, text
from sqlalchemy.orm import selectinload

from core import settings
from core.authorize import Assignment, Privilege, Role
from core.database import get_db_session
from core.native_runtime import RuntimeFeature, runtime_binary
from core.socket.tests.socket_wire import CHANGED, ORIGIN, SELF, Client
from core.team import notify_team_access_changed
from core.user import create_access_token, user_service
from core.user.models import User
from tests.authorization_fixtures import grant_privileges


_LISTENING = b"Native HTTP listening on "
MEMORY = "memory.invalidate"


@asynccontextmanager
async def mounted_socket(*arguments: str) -> AsyncIterator[tuple[asyncio.subprocess.Process, str]]:
    binary = runtime_binary(RuntimeFeature.SOCKET_AVATAR_STREAM)
    if binary is None:
        pytest.skip("This image predates the native Socket.IO mount")
    assert settings.POSTGRES_DB.startswith("test_concurrency_")
    process = await asyncio.create_subprocess_exec(
        str(binary), "serve-native-http", "--socket-avatar", *arguments, "127.0.0.1:0",
        env={**os.environ, "PATH": "/nonexistent", "APP_HOST": ORIGIN, "POSTGRES_DB": settings.POSTGRES_DB},
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        assert process.stderr is not None
        async with asyncio.timeout(8):
            listening = await process.stderr.readline()
        assert listening.startswith(_LISTENING), listening.decode(errors="replace").strip()
        yield process, "http://" + listening[len(_LISTENING):].strip().decode("ascii")
    finally:
        if process.returncode is None:
            with suppress(ProcessLookupError):
                process.kill()
            await process.wait()


async def expect_listener(endpoint: str, name: str, *, healthy: bool = True, restarts: int = 0) -> None:
    async with httpx.AsyncClient(base_url=endpoint, timeout=2, trust_env=False) as http:
        async with asyncio.timeout(5):
            while True:
                readiness = await http.get("/api/health/ready")
                assert readiness.status_code == 200
                listener = readiness.json()["checks"][name]
                if listener["status"] == ("ok" if healthy else "error") and listener["restarts"] == restarts:
                    return
                await asyncio.sleep(0.05)


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_standalone_socket_uses_persistent_key_and_committed_avatar_source() -> None:
    async with get_db_session() as db:
        user = User(email="native-socket-avatar@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.commit()
        owner_id = user.id
        token = create_access_token({"sub": user.email, "user_id": owner_id, "auth_version": user.auth_version})

    async with mounted_socket() as (process, endpoint):
        await expect_listener(endpoint, "socket_avatar_listener")
        client = Client()
        auth = {"token": token, "events": [CHANGED, SELF]}
        async with client.connect(endpoint, auth, ["polling", "websocket"]):
            async with get_db_session():
                outcome = await user_service.update_avatar(owner_id, b"\x89PNG\r\n\x1a\nknown", "image/png")
                assert outcome is not None
            await client.next_event(CHANGED)
            await client.next_event(SELF)
            assert client.socket.transport() == "websocket"
            process.terminate()
            await asyncio.wait_for(client.disconnected.wait(), 5)
        assert await asyncio.wait_for(process.wait(), 7) == 0


def memory_client() -> Client:
    client = Client()
    client.socket.on(MEMORY, lambda payload: client.events.put_nowait((MEMORY, payload)))
    return client


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_memory_invalidation_checks_the_selected_role_and_resyncs_after_listen_loss() -> None:
    async with get_db_session() as db:
        user = User(email="native-socket-memory@example.test", hashed_password="unused", is_active=True)
        db.add(user)
        await db.flush()
        await grant_privileges(db, user.id, "MEMORY_EDIT")
        granted = (await db.scalars(select(Assignment).where(Assignment.user_id == user.id))).one()
        allowed_id = granted.id
        other_role = Role(code="socket-memory-alternate")
        db.add(other_role)
        await db.flush()
        other_id = other_role.id
        db.add(Assignment(user_id=user.id, role_id=other_id))
        await db.commit()
        claims = {"sub": user.email, "user_id": user.id, "auth_version": user.auth_version}
        allowed_token = create_access_token({**claims, "role_id": granted.role_id})
        denied_token = create_access_token({**claims, "role_id": other_id})

    async with mounted_socket() as (process, endpoint), AsyncExitStack() as stack:
        await expect_listener(endpoint, "socket_memory_listener")
        allowed = await stack.enter_async_context(memory_client().connect(
            endpoint, {"token": allowed_token, "events": [MEMORY]}, ["polling", "websocket"],
        ))
        denied = await stack.enter_async_context(memory_client().connect(
            endpoint, {"token": denied_token, "events": [MEMORY]}, ["websocket"],
        ))
        legacy = await stack.enter_async_context(memory_client().connect(
            endpoint, {"token": allowed_token}, ["websocket"],
        ))
        no_interest = await stack.enter_async_context(memory_client().connect(
            endpoint, {"token": allowed_token, "events": []}, ["websocket"],
        ))
        # Team changes use the same Memory observer after committing access
        # changes. The adapter sends a wakeup, not the changed ACL or audience.
        await notify_team_access_changed()
        await allowed.next_event(MEMORY)
        await legacy.next_event(MEMORY)
        await denied.expect_no_event()
        await no_interest.expect_no_event()

        async with get_db_session() as db:
            assignment = await db.get(Assignment, allowed_id)
            assert assignment is not None
            await db.delete(assignment)
        await notify_team_access_changed()
        await allowed.expect_no_event()
        await legacy.expect_no_event()
        assert allowed.socket.connected and denied.socket.connected

        async with get_db_session() as db:
            role = (await db.scalars(select(Role).options(selectinload(Role.privileges)).where(Role.id == other_id))).one()
            admin = (await db.scalars(select(Privilege).where(Privilege.code == "MEMORY_ADMIN"))).one()
            role.privileges = [admin]
        async with get_db_session() as db:
            terminated = await db.scalar(text("""
                SELECT pg_terminate_backend(pid)
                FROM pg_stat_activity
                WHERE application_name = 'galaris-postgres-listen'
                AND datname = current_database() AND query LIKE '%galaris_memory_invalidation%'
            """))
        assert terminated is True
        await expect_listener(endpoint, "socket_memory_listener", healthy=False)
        # This wakeup is lost while the listener is detached. Its replacement
        # must re-check the newly granted role without exposing older audiences.
        await notify_team_access_changed()
        await denied.next_event(MEMORY)
        await expect_listener(endpoint, "socket_memory_listener", restarts=1)
        await allowed.expect_no_event()
        await legacy.expect_no_event()
        await no_interest.expect_no_event()
        process.terminate()
        assert await asyncio.wait_for(process.wait(), 7) == 0
