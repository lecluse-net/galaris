"""Probe exactly one frozen, authorized Claude Manager instance."""

import asyncio
import hashlib
import json
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

import httpx
import pytest
from cryptography.fernet import Fernet, InvalidToken
from sqlalchemy import select, text
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from app.agent.models import Agent, Title
from app.harnesses.models import AgentHarness, HarnessExecutionConfiguration
from app.task.models import Task, TaskStatus
from core.authorize import Assignment, Privilege, Role
from core.database import middleware as database_middleware
from core.database.database import db_session_ctx
from core.http.tests.test_native_http import _standalone
from core.params import Param, Params, params_service, runtime_settings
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


@pytest.mark.asyncio
@pytest.mark.parametrize("standalone", [False, True], ids=["fastapi-oracle", "native"])
async def test_initial_codex_selection_persists_without_provisioning(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
    standalone: bool,
) -> None:
    from main import app

    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    owner = {"email": "synthetic-harness-owner@example.com", "password": "synthetic-harness-password-197"}
    neighbor = {**owner, "email": "synthetic-harness-neighbor@example.com"}
    manager_calls: list[bytes] = []

    async def refresh_reference_settings() -> None:
        if not standalone:
            async with committed_database() as reader:
                token = db_session_ctx.set(reader)
                try:
                    await params_service.refresh()
                finally:
                    db_session_ctx.reset(token)

    async def unexpected_manager(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            manager_calls.append(await reader.readline())
            writer.write(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            await writer.drain()
        finally:
            writer.close()

    async with committed_database.begin() as writer:
        grants = (await writer.scalars(select(Privilege).where(Privilege.code.in_(("AGENT_ACCESS", "AGENT_EDIT"))))).all()
        assert len(grants) == 2
        role = Role(code="synthetic-harness-editor", privileges=list(grants))
        title = Title(label="Synthetic Harness title", gender="F")
        password = encrypt_password(owner["password"])
        users = [User(email=identity["email"], hashed_password=password, is_active=True) for identity in (owner, neighbor)]
        writer.add_all([role, title, *users])
        await writer.flush()
        writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True) for user in users])
        agents = [
            Agent(code=f"synthetic-harness-{suffix}", first_name="Synthetic", last_name=suffix,
                  user_id=users[0].id, title_id=title.id, agent_driver="internal")
            for suffix in ("initial", "blocked", "disabled")
        ]
        writer.add_all(agents)
        await writer.flush()
        initial, blocked, disabled = (agent.id for agent in agents)
        role_id = role.id
        blocker = Task(id=uuid4(), label="Synthetic paused Task", objective="Synthetic",
                       agent_id=blocked, status=TaskStatus.PAUSE, paused=True)
        writer.add(blocker)
        await writer.flush()
        blocker_id = blocker.id
        await writer.merge(Param(name="harness.codex.enabled", value="true"))

    async with await asyncio.start_server(unexpected_manager, "127.0.0.1", 0) as listener:
        base_url = f"http://127.0.0.1:{listener.sockets[0].getsockname()[1]}"
        monkeypatch.setattr(runtime_settings, "HARNESS_MANAGER_URL", base_url)
        manager_value = Fernet.generate_key().decode()
        monkeypatch.setattr(runtime_settings, "HARNESS_MANAGER_SECRET", manager_value)
        async with committed_database.begin() as writer:
            await writer.merge(Param(name=Params.HARNESS_MANAGER_URL, value=base_url))
            await writer.merge(Param(name=Params.HARNESS_MANAGER_SECRET, value=encrypt_value(manager_value)))
        await refresh_reference_settings()
        context = (_standalone(settings.POSTGRES_DB) if standalone else
                   httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost"))
        async with context as client:
            async def login(credentials: dict[str, str]) -> dict[str, str]:
                result = await client.post("/api/auth/login-json", json=credentials)
                assert result.status_code == 200
                client.cookies.clear()
                return {"Authorization": f"Bearer {result.json()['access_token']}"}

            headers = await login(owner)
            catalogue = await client.get("/api/harnesses/catalog?enabled_only=true", headers=headers)
            assert catalogue.status_code == 200
            codex = next(item for item in catalogue.json() if item["provider_code"] == "codex")
            payload = {"harness_id": codex["id"]}

            base = "/api/harnesses/agents"
            denied = await client.put(f"{base}/{initial}", headers=await login(neighbor), json=payload)
            selected = await client.put(f"{base}/{initial}", headers=headers, json=payload)
            assert selected.status_code == 202, selected.text
            assert denied.status_code == 403
            assert codex.get("selectable", True) is True
            expected = selected.json()
            assert expected["internal"] is False and expected["containerized"] is True
            assert expected["provider_code"] == "codex" and expected["driver_code"] == "openai_messages"
            assert expected["harness_id"] == codex["id"] and expected["lifecycle_status"] == "absent"
            assert not expected["token_configured"] and expected["base_url"] is None
            assert (await client.get(f"{base}/{initial}", headers=headers)).json() == expected

            first, second = await asyncio.gather(*(
                client.put(f"{base}/{initial}", headers=headers, json=payload) for _ in range(2)
            ))
            assert first.status_code == second.status_code == 202
            assert first.json() == second.json() == expected
            held = await client.put(f"{base}/{blocked}", headers=headers, json=payload)
            assert held.status_code == 409 and "non-terminal" in held.text
            async with committed_database.begin() as writer:
                root = await writer.get(Task, blocker_id)
                assert root is not None
                root.status = TaskStatus.ERROR
                await writer.merge(Param(name="harness.codex.enabled", value="false"))
            await refresh_reference_settings()
            off = await client.put(f"{base}/{disabled}", headers=headers, json=payload)
            assert off.status_code == 409 and "disabled" in off.text
            async with committed_database.begin() as writer:
                await writer.merge(Param(name="harness.codex.enabled", value="true"))
            await refresh_reference_settings()
            resumed = await client.put(f"{base}/{blocked}", headers=headers, json=payload)
            assert resumed.status_code == 202 and resumed.json()["lifecycle_status"] == "absent"
            if standalone:
                # A terminal root can be reopened without acquiring a new
                # Agent FK lock. The PUT must contend on the root itself.
                async with committed_database.begin() as writer:
                    root = await writer.get(Task, blocker_id)
                    assert root is not None
                    root.status = TaskStatus.EXEC
                    await writer.flush()
                    busy = await client.put(f"{base}/{blocked}", headers=headers, json=payload)
                    assert busy.status_code == 409 and "busy" in busy.text
                reopened = await client.put(f"{base}/{blocked}", headers=headers, json=payload)
                assert reopened.status_code == 409 and "non-terminal" in reopened.text
                assert (await client.get(f"{base}/{blocked}", headers=headers)).json() == resumed.json()

            async with committed_database.begin() as writer:
                await writer.execute(text("""
                    DELETE FROM public.role_privileges
                    WHERE role_id=:role AND privilege_id=(SELECT id FROM public.privileges WHERE code='AGENT_EDIT')
                """), {"role": role_id})
            refused = await client.put(f"{base}/{disabled}", headers=headers, json=payload)
            assert refused.status_code == 403
            assert manager_calls == []

    async with committed_database() as reader:
        rows = (await reader.scalars(select(AgentHarness).where(AgentHarness.agent_id.in_((initial, blocked, disabled))))).all()
        assert {row.agent_id for row in rows} == {initial, blocked}
        assert all(row.harness_id is None and row.runtime_base_url is None and row.runtime_token_encrypted is None
                   and row.lifecycle_status == "absent" for row in rows)


@pytest.mark.asyncio
@pytest.mark.parametrize("method", ["DELETE", "PUT"])
async def test_only_a_native_unprovisioned_preference_can_return_to_internal(
    committed_database: async_sessionmaker[AsyncSession], method: str,
) -> None:
    email, password = "synthetic-harness-return@example.com", "synthetic-harness-return-197"
    async with committed_database.begin() as writer:
        edit = await writer.scalar(select(Privilege).where(Privilege.code == "AGENT_EDIT"))
        assert edit is not None
        role = Role(code="synthetic-harness-return", privileges=[edit])
        title = Title(label="Synthetic Harness return title", gender="F")
        user = User(email=email, hashed_password=encrypt_password(password), is_active=True)
        writer.add_all([role, title, user])
        await writer.flush()
        writer.add(Assignment(user_id=user.id, role_id=role.id, is_default=True))
        agents = [
            Agent(code=f"synthetic-return-{suffix}", first_name="Synthetic", last_name=suffix,
                  user_id=user.id, title_id=title.id,
                  agent_driver="openai_messages" if suffix == "historical" else "internal")
            for suffix in ("initial", "ready", "provisioning", "effect", "historical")
        ]
        writer.add_all(agents)
        await writer.flush()
        fresh, ready, provisioning, effect, historical = (agent.id for agent in agents)
        actor_id = user.id
        writer.add(AgentHarness(agent_id=historical, provider_code="codex", lifecycle_status="absent"))
        await writer.merge(Param(name="harness.codex.enabled", value="true"))

    async with _standalone(settings.POSTGRES_DB) as native:
        result = await native.post("/api/auth/login-json", json={"email": email, "password": password})
        assert result.status_code == 200
        native.cookies.clear()
        headers = {"Authorization": f"Bearer {result.json()['access_token']}"}

        async def return_internal(agent: int) -> httpx.Response:
            path = f"/api/harnesses/agents/{agent}"
            if method == "DELETE":
                return await native.delete(path, headers=headers)
            return await native.put(path, headers=headers, json={"driver_code": "internal"})

        url = f"/api/harnesses/agents/{fresh}"
        initial = await native.get(url, headers=headers)
        assert initial.status_code == 200 and initial.json()["internal"]
        choices = await native.get("/api/harnesses/catalog?enabled_only=true", headers=headers)
        codex = next(item for item in choices.json() if item["provider_code"] == "codex")
        for agent in (fresh, ready, provisioning, effect):
            selection = await native.put(f"/api/harnesses/agents/{agent}", headers=headers, json={"harness_id": codex["id"]})
            assert selection.status_code == 202, selection.text
            assert "native_pending_preference" not in selection.text
        async with committed_database.begin() as writer:
            await writer.merge(Param(name="harness.codex.enabled", value="false"))
        restored = await return_internal(fresh)
        assert restored.status_code == 202, restored.text
        assert restored.json() == initial.json()
        assert (await return_internal(fresh)).json() == initial.json()
        assert (await native.get(url, headers=headers)).json() == initial.json()

        blocker = Task(id=uuid4(), label="Synthetic return blocker", objective="Synthetic",
                       agent_id=effect, status=TaskStatus.PAUSE, paused=True)
        async with committed_database.begin() as writer:
            writer.add(blocker)
        open_task = await return_internal(effect)
        assert open_task.status_code == 409 and "non-terminal" in open_task.text
        async with committed_database.begin() as writer:
            root = await writer.get(Task, blocker.id)
            assert root is not None
            root.status = TaskStatus.ERROR
            for agent in (ready, provisioning, effect):
                row = await writer.scalar(select(AgentHarness).where(AgentHarness.agent_id == agent))
                assert row is not None
                if agent == ready:
                    row.lifecycle_status = "ready"
                elif agent == provisioning:
                    row.lifecycle_status = "provisioning"
                else:
                    row.provider_metadata = {**row.provider_metadata, "selection_operation": str(uuid4())}
        for agent in (ready, provisioning, effect, historical):
            denied = await return_internal(agent)
            assert denied.status_code == 409, denied.text

    async with committed_database() as reader:
        rows = (await reader.scalars(select(AgentHarness).where(AgentHarness.agent_id.in_(
            (fresh, ready, provisioning, effect, historical),
        )))).all()
        actual = {row.agent_id: row for row in rows}
        assert set(actual) == {ready, provisioning, effect, historical}
        assert actual[ready].lifecycle_status == "ready" and actual[provisioning].lifecycle_status == "provisioning"
        assert "selection_operation" in actual[effect].provider_metadata
        assert not actual[historical].provider_metadata
        internal = await reader.get(Agent, fresh)
        assert internal and internal.agent_driver == "internal" and internal.updated_by == actor_id


@pytest.mark.asyncio
async def test_live_managed_directory_worker_restarts_with_receipt_and_does_not_starve(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    """Only the live standalone supervisor may advance the durable input."""
    expected: dict[str, dict[str, str]] = {}
    receipts: dict[str, dict[str, str]] = {}
    requests: list[tuple[str, str]] = []
    key = Fernet.generate_key()
    cipher = Fernet(key)
    posted, dropped, another_sweep = asyncio.Event(), asyncio.Event(), asyncio.Event()
    contender = "synthetic-queue-contended"
    missing = "synthetic-queue-unconfirmed"
    restart = "synthetic-queue-resume"

    def fingerprint(value: object) -> str:
        return hashlib.sha256(json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()).hexdigest()

    async def manager(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            request, *headers = (await reader.readuntil(b"\r\n\r\n")).decode("ascii").split("\r\n")
            fields = dict((name.lower(), value.strip()) for name, value in
                          (line.split(":", 1) for line in headers if ":" in line))
            method, raw, _ = request.split()
            route = urlsplit(raw)
            path = route.path
            token = fields.get("x-harness-token", "")
            try:
                authed = cipher.decrypt(token.encode(), ttl=60) == b"auth" and "authorization" not in fields
            except InvalidToken:
                authed = False
            if not authed:
                status, payload = "403 Forbidden", {}
            elif (method, path) == ("GET", "/managed/"):
                requests.append((method, path))
                status, payload = "200 OK", {"service": "bridge.harness", "capabilities": ["creation-receipt/v1"]}
            elif (method, path) == ("POST", "/managed/instances"):
                size = int(fields.get("content-length", "0"))
                assert 0 < size < 4096
                value = json.loads(await reader.readexactly(size))
                name = value["name"]
                requests.append((method, name))
                assert value == {"name": name, "template": None, **expected[name]}
                if name in receipts:
                    status, payload = "409 Conflict", {}
                else:
                    receipts[name] = {"instance": name, "status": "created", **expected[name]}
                    posted.set()
                    # The manager has committed its side of creation. Leave
                    # the connection without an ACK until shutdown is proven.
                    await dropped.wait()
                    return
            elif method == "GET" and path.endswith("/creation-receipt"):
                name = path.split("/")[-2]
                requests.append((method, name))
                assert parse_qs(route.query) == {key: [value] for key, value in expected[name].items()}
                payload = receipts.get(name, {})
                status = "200 OK" if payload else "404 Not Found"
                if requests.count(("GET", missing)) >= 3:
                    another_sweep.set()
            else:
                raise AssertionError(f"Unexpected synthetic manager request {method} {path}")
            encoded = json.dumps(payload).encode()
            writer.write(
                f"HTTP/1.1 {status}\r\nContent-Type: application/json\r\n"
                f"Content-Length: {len(encoded)}\r\nConnection: close\r\n\r\n".encode() + encoded,
            )
            await writer.drain()
        finally:
            writer.close()

    async def row(agent: int):
        async with committed_database() as db:
            return (await db.execute(text("""
                SELECT lifecycle_status,provider_metadata,runtime_base_url,runtime_model,runtime_token_encrypted
                FROM public.agent_harnesses WHERE agent_id=:agent
            """), {"agent": agent})).mappings().one()

    async def phase(agent: int) -> str:
        observed = await row(agent)
        assert observed["lifecycle_status"] == "provisioning"
        assert observed["runtime_base_url"] is observed["runtime_model"] is observed["runtime_token_encrypted"] is None
        return observed["provider_metadata"]["native_codex_creation"]["phase"]

    async with await asyncio.start_server(manager, "127.0.0.1", 0) as listener:
        origin = f"http://127.0.0.1:{listener.sockets[0].getsockname()[1]}/managed"
        async with committed_database.begin() as writer:
            for name, value in (
                (Params.HARNESS_MANAGER_URL, origin),
                (Params.HARNESS_MANAGER_SECRET, encrypt_value(key.decode())),
                ("harness.codex.enabled", "true"),
            ):
                await writer.merge(Param(name=name, value=value))
            edit = await writer.scalar(select(Privilege).where(Privilege.code == "AGENT_EDIT"))
            assert edit is not None
            roles = [Role(code="synthetic-harness-worker-editor", privileges=[edit]),
                     Role(code="synthetic-harness-worker-revoked", privileges=[edit])]
            users = [
                User(email=f"synthetic-worker-{kind}@example.com", is_active=True, hashed_password="unused")
                for kind in ("editor", "revoked")
            ]
            title = Title(label="Synthetic Harness worker title", gender="F")
            writer.add_all([title, *roles, *users])
            await writer.flush()
            writer.add_all([Assignment(user_id=user.id, role_id=role.id, is_default=True)
                            for user, role in zip(users, roles, strict=True)])
            rows = (await writer.execute(text("""
                SELECT name,value FROM public.params
                WHERE name IN ('HARNESS_MANAGER_URL','HARNESS_MANAGER_SECRET','harness.codex.enabled')
                ORDER BY name
            """))).all()
            policy = (await writer.execute(text("""
                SELECT id::text AS id,revision,deleted_at IS NULL AS active,policy
                FROM public.harness_execution_configurations WHERE provider_code='codex'
            """))).mappings().one_or_none()
            binding = fingerprint([[list(item) for item in rows], dict(policy) if policy is not None else None])
            ids: dict[str, int] = {}
            denied_names = [f"synthetic-queue-revoked-{index}" for index in range(10)]
            for name in (missing, contender, *denied_names, restart):
                index = int(name in denied_names)
                user, role = users[index], roles[index]
                agent = Agent(
                    code=name, user_id=user.id, title_id=title.id,
                    first_name="Synthetic", last_name="Queue", agent_driver="openai_messages",
                )
                writer.add(agent)
                await writer.flush()
                slot = uuid4()
                args = {"operation_id": str(uuid4()), "request_digest": fingerprint({"name": name, "template": None})}
                expected[name] = args
                writer.add(AgentHarness(
                    id=slot, agent_id=agent.id, provider_code="codex", lifecycle_status="provisioning",
                    provider_metadata={"native_codex_creation": {
                        "phase": "submitted" if name == missing else "queued",
                        "identity": {
                            "version": 1, "slot": {"id": str(slot), "revision": 1},
                            "agent": {"id": agent.id, "code": name, "manager": user.id, "authorization_version": 0},
                            "requester": {"user_id": user.id, "role_id": role.id, "credential": {
                                "kind": "browser_jwt", "auth_version": 0, "session_family": None,
                            }},
                            "manager_binding": binding, **args,
                        },
                    }},
                ))
                ids[name] = agent.id
            revoked_role = roles[1].id
        async with committed_database.begin() as writer:
            await writer.execute(text("DELETE FROM public.role_privileges WHERE role_id=:role"), {"role": revoked_role})

        try:
            async with committed_database.begin() as locker:
                await locker.execute(text("SELECT id FROM public.agents WHERE id=:agent FOR UPDATE"), {
                    "agent": ids[contender],
                })
                async with _standalone(settings.POSTGRES_DB) as native:
                    assert (await native.get("/api/health/ready")).status_code == 200
                    try:
                        await asyncio.wait_for(posted.wait(), 16)
                    except TimeoutError:
                        pytest.fail(f"Live scheduler did not submit the eligible row, trace={requests!r}")
                    assert await phase(ids[restart]) == "submitted"
                    assert requests == [("GET", missing), ("GET", "/managed/"), ("POST", restart)]
                    async with committed_database.begin() as writer:
                        await writer.execute(text("""
                            SELECT id FROM public.agents WHERE id=:agent FOR UPDATE NOWAIT
                        """), {"agent": ids[restart]})
                        await writer.execute(text("""
                            SELECT id FROM public.agent_harnesses WHERE agent_id=:agent FOR UPDATE NOWAIT
                        """), {"agent": ids[restart]})
                # The local sender exited with the receiver's ACK still lost.
                dropped.set()
                assert await phase(ids[restart]) == "submitted"
                async with _standalone(settings.POSTGRES_DB) as native:
                    assert (await native.get("/api/health/ready")).status_code == 200
                    async with asyncio.timeout(16):
                        while await phase(ids[restart]) != "directory_created":
                            await asyncio.sleep(.05)
                    # Wait for the next sweep to see the unresolved sibling.
                    # It must not issue another read for the completed row.
                    await asyncio.wait_for(another_sweep.wait(), 7)
                    assert requests.count(("GET", restart)) == 1
                    assert [item for item in requests if item[0] == "POST"] == [("POST", restart)]
                assert await phase(ids[missing]) == "submitted"
                assert await phase(ids[contender]) == "queued"
                for name in denied_names:
                    assert await phase(ids[name]) == "queued"
                assert set(receipts) == {restart}
        finally:
            dropped.set()
