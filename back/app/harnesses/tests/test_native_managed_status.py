"""Probe exactly one frozen, authorized Claude Manager instance."""

import asyncio
import json

import httpx
import pytest
from cryptography.fernet import Fernet
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.harnesses.models import AgentHarness, HarnessExecutionConfiguration
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, runtime_settings
from core.settings import settings
from core.user.models import User
from core.user.user_service import encrypt_password
from core.util import encrypt_value


@pytest.mark.asyncio
async def test_native_managed_status_observes_authorized_manager_without_a_database_transaction(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    secret = Fernet.generate_key()
    manager = Fernet(secret)
    private = "synthetic-manager-private-detail"
    requests: list[tuple[str, bytes | None]] = []
    invoked = asyncio.Event()
    released = asyncio.Event()
    released.set()
    mode = {"status": "running", "reply": "normal", "instance": "synthetic-managed-claude"}

    async def probe(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            raw = await reader.readuntil(b"\r\n\r\n")
            method, *headers = raw.decode("ascii").split("\r\n")
            fields = dict(header.split(":", 1) for header in headers if ":" in header)
            token = next((value.strip() for key, value in fields.items() if key.lower() == "x-harness-token"), None)
            assert not any(key.lower() == "authorization" for key in fields)
            requests.append((method, manager.decrypt(token.encode(), ttl=60) if token is not None else None))
            invoked.set()
            await released.wait()
            if mode["reply"] == "redirect":
                writer.write(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /must-not-follow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            else:
                body = json.dumps({"status": mode["status"], "instance": mode["instance"]}).encode()
                writer.write(f"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode() + body)
            await writer.drain()
        except (ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            writer.close()

    async with await asyncio.start_server(probe, "127.0.0.1", 0) as listener:
        base_url = f"http://127.0.0.1:{listener.sockets[0].getsockname()[1]}/managed"
        monkeypatch.setattr(runtime_settings, "HARNESS_MANAGER_URL", base_url)
        monkeypatch.setattr(runtime_settings, "HARNESS_MANAGER_SECRET", secret.decode())
        owner = {"email": "synthetic-managed-owner@example.com", "password": "synthetic-managed-password-197"}
        other = {**owner, "email": "synthetic-managed-neighbor@example.com"}
        async with committed_database.begin() as writer:
            privilege = await writer.scalar(select(Privilege).where(Privilege.code == "AGENT_ACCESS"))
            assert privilege is not None
            role = Role(code="synthetic-managed-reader", privileges=[privilege])
            title = Title(label="Synthetic manager title", gender="F")
            hashed = encrypt_password(owner["password"])
            manager_user = User(email=owner["email"], hashed_password=hashed, is_active=True)
            neighbor = User(email=other["email"], hashed_password=hashed, is_active=True)
            writer.add_all([role, title, manager_user, neighbor])
            await writer.flush()
            writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in (manager_user, neighbor)])
            agent = Agent(code=mode["instance"], first_name="Synthetic legacy", last_name="", user_id=manager_user.id,
                          title_id=title.id, agent_driver="openai_messages")
            writer.add(agent)
            await writer.flush()
            selection = AgentHarness(agent_id=agent.id, provider_code="claude_agent", lifecycle_status="ready",
                                     runtime_base_url=f"{base_url}/ignore-runtime-coordinate", runtime_token_encrypted=private)
            writer.add(selection)
            await writer.flush()
            await writer.merge(Param(name=Params.HARNESS_MANAGER_URL, value=base_url))
            await writer.merge(Param(name=Params.HARNESS_MANAGER_SECRET, value=encrypt_value(secret.decode())))
            identity, selection_id, neighbor_id = agent.id, selection.id, neighbor.id
        path = f"/api/harnesses/agents/{identity}/status"

        try:
            async with (
                httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
                _standalone(settings.POSTGRES_DB) as native,
            ):
                assert (await native.get(path)).status_code == 401
                async with httpx.AsyncClient(base_url=native.base_url, trust_env=False) as other_browser:
                    neighbor_login = await other_browser.post("/api/auth/login-json", json=other)
                assert neighbor_login.status_code == 200
                neighbor_headers = {"Authorization": f"Bearer {neighbor_login.json()['access_token']}"}
                assert (await native.get(path, headers=neighbor_headers)).status_code == 403
                assert requests == []
                login = await native.post("/api/auth/login-json", json=owner)
                assert login.status_code == 200 and "Set-Cookie" in login.headers
                headers = {"Authorization": f"Bearer {login.json()['access_token']}"}

                released.clear()
                pending = asyncio.create_task(native.get(path, headers=headers))
                try:
                    await asyncio.wait_for(invoked.wait(), 3)
                    async with committed_database() as db:
                        transactions = await db.scalar(text("""SELECT count(*) FROM pg_stat_activity
                            WHERE application_name = 'galaris-http-read' AND datname = current_database()
                            AND xact_start IS NOT NULL"""))
                    assert transactions == 0
                finally:
                    released.set()
                running = await pending
                reference = await legacy.get(path, headers=headers)
                assert running.status_code == reference.status_code == 200
                assert running.json() == reference.json()
                assert running.json()["available_actions"] == ["stop"]
                assert requests == [("GET /managed/instances/synthetic-managed-claude/status HTTP/1.1", b"auth")] * 2

                mode["status"] = "stopped"
                stopped = await native.get(path, headers=headers)
                assert stopped.status_code == 200 and stopped.json()["available_actions"] == ["start"]
                before = len(requests)
                async with committed_database.begin() as writer:
                    limits = HarnessExecutionConfiguration(provider_code="claude_agent", policy={"disabled_capabilities": ["status", "start"]})
                    writer.add(limits)
                    await writer.flush()
                    limits_id = limits.id
                muted = await native.get(path, headers=headers)
                reference = await legacy.get(path, headers=headers)
                assert muted.status_code == reference.status_code == 200 and muted.json() == reference.json()
                assert muted.json()["status"] == "ready" and muted.json()["available_actions"] == []
                assert len(requests) == before
                async with committed_database.begin() as writer:
                    limits = await writer.get(HarnessExecutionConfiguration, limits_id)
                    deployment = await writer.get(AgentHarness, selection_id)
                    assert limits is not None and deployment is not None
                    limits.policy = {}
                    deployment.lifecycle_status = "error"
                    deployment.last_error = private
                persisted = await native.get(path, headers=headers)
                assert persisted.status_code == 200 and persisted.json()["lifecycle_status"] == "error"
                assert persisted.json()["last_error"] == "The external Harness reported an error"
                assert private not in persisted.text and len(requests) == before

                async with committed_database.begin() as writer:
                    deployment = await writer.get(AgentHarness, selection_id)
                    assert deployment is not None
                    deployment.lifecycle_status = "ready"
                for bad, remote_status in (("redirect", "stopped"), ("normal", private)):
                    mode.update(reply=bad, status=remote_status)
                    failed = await native.get(path, headers=headers)
                    assert failed.status_code == 503 and failed.json() == {"detail": "The Harness manager is unavailable"}
                    assert private not in failed.text and base_url not in failed.text
                    before += 1
                    assert len(requests) == before  # No retries or redirect following.

                mode.update(reply="normal", status="stopped")
                released.clear()
                timeout = await native.get(path, headers=headers, timeout=20)
                assert timeout.status_code == 503 and timeout.json() == {"detail": "The Harness manager timed out"}
                released.set()
                before += 1
                assert len(requests) == before
                async with committed_database.begin() as writer:
                    agent = await writer.get(Agent, identity)
                    assert agent is not None
                    agent.user_id = neighbor_id
                assert (await native.get(path, headers=headers)).status_code == 403
                assert len(requests) == before
        finally:
            released.set()
