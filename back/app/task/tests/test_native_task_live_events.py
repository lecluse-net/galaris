"""The native worker publishes the committed Task to its authorized browser audience."""

import asyncio
from contextlib import AsyncExitStack, suppress

import httpx
import pytest
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.task.tests.test_standalone_task_scheduler import provider, submit
from app.task.tests.test_standalone_task_worker import awaiting_upstream, configure_agent, expect, launch
from core.socket.tests.socket_wire import Client
from core.socket.tests.test_socket_standalone import expect_listener, mounted_socket
from core.user import create_access_token
from core.user.models import User
from tests.authorization_fixtures import grant_privileges


EVENT = "task.update"


def client_for_updates() -> Client:
    client = Client()
    client.socket.on(EVENT, lambda payload: client.events.put_nowait((EVENT, payload)))
    return client


async def update(client: Client, phase: str, task: str) -> dict[str, object]:
    event, payload = await asyncio.wait_for(client.events.get(), timeout=6)
    assert event == EVENT and isinstance(payload, dict), payload
    result = payload["data"]
    assert isinstance(result, dict) and result["id"] == task and result["status"] == phase, result
    return result


@pytest.mark.asyncio
async def test_native_task_updates_follow_the_committed_worker_and_live_audience(
    committed_database: async_sessionmaker[AsyncSession], unused_tcp_port: int,
) -> None:
    agent = await configure_agent(committed_database, unused_tcp_port)
    async with committed_database.begin() as db:
        outsider = User(email="native-update-other@example.test", hashed_password="unused", is_active=True)
        db.add(outsider)
        await db.flush()
        await grant_privileges(db, outsider.id, "TASK_ACCESS")
        outsider_token = create_access_token({
            "sub": outsider.email, "user_id": outsider.id, "auth_version": outsider.auth_version,
        })

    async with (
        provider(unused_tcp_port) as wire,
        mounted_socket() as (_, endpoint),
        httpx.AsyncClient(base_url=endpoint, timeout=4, trust_env=False) as http,
        AsyncExitStack() as stack,
    ):
        await expect_listener(endpoint, "socket_task_archival_listener")
        owner_token = agent.headers["Authorization"].removeprefix("Bearer ")
        owner = await stack.enter_async_context(client_for_updates().connect(
            endpoint, {"token": owner_token, "events": [EVENT]}, ["polling", "websocket"],
        ))
        unrelated = await stack.enter_async_context(client_for_updates().connect(
            endpoint, {"token": outsider_token, "events": [EVENT]}, ["websocket"],
        ))
        task = await submit(http, agent, "Send a synthetic native update.")
        worker = await launch(task)
        try:
            await awaiting_upstream(worker, wire.arrived)
            begun = await update(owner, "EXEC", str(task))
            await unrelated.expect_no_event()
            wire.release.set()
            await expect(worker, "completed")
            completed = await update(owner, "SUCCESS", str(task))
            read = await http.get(f"/api/tasks/{task}", headers=agent.headers)
            assert read.status_code == 200 and read.json() == completed
            assert int(str(completed["revision"])) > int(str(begun["revision"]))
            await unrelated.expect_no_event()
        finally:
            wire.release.set()
            if worker.returncode is None:
                with suppress(ProcessLookupError):
                    worker.kill()
                await worker.wait()
        await expect(await launch(task), "immutable")
        await owner.expect_no_event()
        assert wire.received == ["Send a synthetic native update."]
