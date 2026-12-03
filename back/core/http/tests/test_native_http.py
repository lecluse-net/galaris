"""Exercise the standalone listener and its readiness probe on the isolated database."""

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from datetime import timedelta
from email.utils import parsedate_to_datetime
from http.cookies import SimpleCookie
import os
import socket

import httpx
import jwt
import pytest
from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker

from core.authorize.models import Assignment, Privilege, Role, RolePrivilege
from core.database import middleware as database_middleware
from core.params.consts import Params
from core.params.models import Param
from core.params.runtime_settings import runtime_settings
from core.secrets import auth_secret_key
from core.settings import settings
from core.user import auth_service
from core.user.models import User, UserRefreshSession
from core.user.user_service import encrypt_password
from core.util import encrypt_value


_RUNTIME = "/usr/local/bin/galaris-runtime"
_LISTENING = b"Native HTTP listening on "


@asynccontextmanager
async def _standalone(
    database: str, *, app_host: str | None = None, container_network: bool = False,
    allowed_hosts: str | None = None,
) -> AsyncIterator[httpx.AsyncClient]:
    assert settings.APP_ENV == "test" and database.startswith("test_concurrency_")
    environment = {**os.environ, "PATH": "/nonexistent", "POSTGRES_DB": database}
    if app_host is not None:
        environment["APP_HOST"] = app_host
    if allowed_hosts is not None:
        environment["BACK_ALLOWED_HOSTS"] = allowed_hosts
    server = await asyncio.create_subprocess_exec(
        _RUNTIME, "serve-native-http", "--container-network" if container_network else "127.0.0.1:0",
        env=environment,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        assert server.stderr is not None
        async with asyncio.timeout(5):
            listening = await server.stderr.readline()
        assert listening.startswith(_LISTENING), listening.decode(errors="replace").strip()
        address = listening[len(_LISTENING):].strip().decode("ascii")
        if container_network:
            address = "127.0.0.1:8000"
        async with httpx.AsyncClient(base_url=f"http://{address}", timeout=4, trust_env=False) as client:
            yield client
    finally:
        if server.returncode is None:
            server.terminate()
        try:
            async with asyncio.timeout(8):
                assert await server.wait() == 0
        finally:
            if server.returncode is None:
                server.kill()
                await server.wait()


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_container_network_is_explicit_and_preserves_local_readiness() -> None:
    denied = await asyncio.create_subprocess_exec(
        _RUNTIME, "serve-native-http", "0.0.0.0:8000", stderr=asyncio.subprocess.PIPE,
    )
    try:
        async with asyncio.timeout(5):
            _, error = await denied.communicate()
        assert denied.returncode == 1
    finally:
        if denied.returncode is None:
            denied.kill()
            await denied.wait()
    assert b"requires a loopback socket address" in error

    # The disposable runner has a Docker interface distinct from loopback.
    # Requests use the same address the reverse proxy would reach from its container.
    interface = socket.gethostbyname(socket.gethostname())
    assert not interface.startswith("127.")
    async with _standalone(settings.POSTGRES_DB, container_network=True) as client:
        assert (await client.get("/api/health/ready")).status_code == 200
        ready = await client.get(f"http://{interface}:8000/api/health/ready", headers={"Host": "backend"})
        assert ready.status_code == 200
        probe = await asyncio.create_subprocess_exec(_RUNTIME, "healthcheck")
        try:
            async with asyncio.timeout(8):
                assert await probe.wait() == 0
        finally:
            if probe.returncode is None:
                probe.kill()
                await probe.wait()


@pytest.mark.asyncio
@pytest.mark.usefixtures("committed_database")
async def test_native_http_readiness_uses_real_postgres_without_invoking_python() -> None:
    for database_available, name in (
        (True, settings.POSTGRES_DB),
        (False, f"{settings.POSTGRES_DB}_missing"),
    ):
        async with _standalone(name) as client:
            for path in ("/api/health", "/api/health/live"):
                liveness = await client.get(path)
                assert liveness.status_code == 200
                assert liveness.json() == {"status": "ok"}

            readiness = await client.get("/api/health/ready")
            assert readiness.status_code == (200 if database_available else 503)
            report = readiness.json()
            assert report["status"] == ("ready" if database_available else "not_ready")
            assert report["checks"]["http_listener"] == {"status": "ok", "critical": True, "restarts": 0}
            assert report["checks"]["database"] == {
                "status": "ok" if database_available else "error", "critical": True, "restarts": 0,
            }
            assert "missing" not in readiness.text
            assert report["loop_lag_seconds"] >= 0 and report["monitor_age_seconds"] >= 0


@pytest.mark.asyncio
async def test_native_signup_status_observes_committed_preferences_and_inactive_accounts(
    committed_database: async_sessionmaker[AsyncSession],
) -> None:
    async with committed_database.begin() as session:
        await session.merge(Param(name="ALLOW_USER_REGISTRATION", value="false"))

    async with _standalone(settings.POSTGRES_DB) as client:
        path = "/api/auth/registration-status"
        initial = await client.get(path)
        assert initial.status_code == 200
        assert initial.headers["Cache-Control"] == "no-store"
        assert initial.json() == {"registration_open": True, "initial_admin_required": True}

        async with committed_database.begin() as session:
            session.add(User(email="inactive@example.test", hashed_password="unused", is_active=False))

        inactive = await client.get(path)
        assert inactive.status_code == 200
        assert inactive.headers["Cache-Control"] == "no-store"
        assert inactive.json() == {"registration_open": False, "initial_admin_required": False}

        async with committed_database.begin() as session:
            await session.merge(Param(name="ALLOW_USER_REGISTRATION", value="true"))

        reopened = await client.get(path)
        assert reopened.status_code == 200
        assert reopened.headers["Cache-Control"] == "no-store"
        assert reopened.json() == {"registration_open": True, "initial_admin_required": False}


@pytest.mark.asyncio
async def test_native_protected_reads_follow_registered_credentials_and_live_role(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    # Login and token management are still owned by the existing entry points.
    # Use their real committed writes so the native process sees the same sessions.
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", "http://localhost")
    monkeypatch.setattr(runtime_settings, "DEFAULT_LANGUAGE", "en")
    credentials = {"email": "native-reader@example.com", "password": "Synthetic-http-reader-123"}
    secret = "synthetic-parameter-never-in-native-http-response"
    async with committed_database.begin() as writer:
        codes = ("LOG_CONFIG_ACCESS", "LANGUAGE_CONFIG_ACCESS", "READ_ROLE")
        grants = {grant.code: grant for grant in await writer.scalars(
            select(Privilege).where(Privilege.code.in_(codes)),
        )}
        assert set(grants) == set(codes)
        active = Role(code="native-selected-role", privileges=[grants["LOG_CONFIG_ACCESS"], grants["READ_ROLE"]])
        other = Role(code="native-unselected-role", privileges=[grants["LANGUAGE_CONFIG_ACCESS"]])
        user = User(email=credentials["email"], hashed_password=encrypt_password(credentials["password"]),
                    is_active=True, language="fr")
        writer.add_all([user, active, other])
        await writer.flush()
        selected = Assignment(user_id=user.id, role_id=active.id, is_default=True)
        writer.add_all([selected, Assignment(user_id=user.id, role_id=other.id)])
        await writer.flush()
        selected_id, role_id, log_grant_id = selected.id, active.id, grants["LOG_CONFIG_ACCESS"].id
        await writer.merge(Param(name=Params.LOGFIRE_TOKEN, value=encrypt_value(secret)))
        await writer.merge(Param(name=Params.DEFAULT_LANGUAGE, value="en"))

    params, privileges = "/api/params", "/api/authorize/my-privileges"
    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url="http://localhost") as legacy,
        _standalone(settings.POSTGRES_DB) as native,
    ):
        anonymous = await legacy.get(privileges)
        assert anonymous.status_code == 401
        for path in (privileges, params):
            denied = await native.get(path)
            assert denied.status_code == 401
            assert denied.headers["WWW-Authenticate"] == "Bearer"
            assert denied.json() == anonymous.json()
        invalid = await native.get(params, headers={"Authorization": "Bearer synthetic-invalid"})
        assert invalid.status_code == 401 and invalid.json() == anonymous.json()

        login = await legacy.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        browser = {"Authorization": f"Bearer {login.json()['access_token']}"}
        created = await legacy.post("/api/auth/me/tokens", json={"label": "Native read qualification"}, headers=browser)
        assert created.status_code == 201, created.text
        token = created.json()
        personal = {"Authorization": f"Bearer {token['token']}"}

        selected_grants = await native.get(privileges, headers=browser)
        assert selected_grants.status_code == 200
        assert selected_grants.json() == ["LOG_CONFIG_ACCESS", "READ_ROLE"]
        sessionless_grants = await native.get(privileges, headers=personal)
        assert sessionless_grants.status_code == 200 and sessionless_grants.json() == []
        expected = await legacy.get(params, headers=browser)
        actual = await native.get(params, headers=browser)
        assert actual.status_code == expected.status_code == 200 and actual.json() == expected.json()
        assert secret not in actual.text
        rows = {row["name"]: row for row in actual.json()["params"]}
        assert rows[Params.LOGFIRE_TOKEN] == {
            "name": Params.LOGFIRE_TOKEN, "secret": True, "configured": True, "value": None, "prompt": None,
        }
        assert {Params.AUTH_SECRET_KEY, Params.DEFAULT_LANGUAGE}.isdisjoint(rows)

        async with committed_database.begin() as writer:
            await writer.execute(delete(RolePrivilege).where(
                RolePrivilege.role_id == role_id, RolePrivilege.privilege_id == log_grant_id,
            ))
        reduced = await native.get(privileges, headers=browser)
        assert reduced.status_code == 200 and reduced.json() == ["READ_ROLE"]
        expected = await legacy.get(params, headers=browser)
        forbidden = await native.get(params, headers=browser)
        assert forbidden.status_code == expected.status_code == 403
        assert forbidden.json() == expected.json()
        assert forbidden.json()["detail"].startswith("Privilège manquant")

        async with committed_database.begin() as writer:
            live_assignment = await writer.get(Assignment, selected_id)
            assert live_assignment is not None
            live_assignment.soft_delete()
        revoked = await native.get(privileges, headers=browser)
        assert revoked.status_code == 200 and revoked.json() == []
        assert (await native.get(params, headers=browser)).status_code == 403
        # A personal token intentionally has no selected role and therefore still
        # uses the remaining live assignment for this ordinary authorized route.
        unselected = await native.get(params, headers=personal)
        assert unselected.status_code == 200
        assert {row["name"] for row in unselected.json()["params"]} == {Params.DEFAULT_LANGUAGE, Params.LOCALIZATION}

        assert (await legacy.delete(f"/api/auth/me/tokens/{token['id']}", headers=browser)).status_code == 204
        assert (await native.get(params, headers=personal)).status_code == 401
        assert (await legacy.post("/api/auth/logout", headers=browser)).status_code == 200
        revoked_family = await native.get(privileges, headers=browser)
        assert revoked_family.status_code == 401 and revoked_family.json() == anonymous.json()


@pytest.mark.asyncio
async def test_native_browser_rotation_and_logout_keep_existing_cookie_and_authority_contract(
    committed_database: async_sessionmaker[AsyncSession], monkeypatch: pytest.MonkeyPatch,
) -> None:
    from main import app

    app_host = "https://native-browser.example.test"
    monkeypatch.setattr(database_middleware, "AsyncSessionLocal", committed_database)
    monkeypatch.setattr(settings, "APP_HOST", app_host)
    cookie_name = settings.AUTH_REFRESH_COOKIE_NAME
    credentials = {"email": "native-browser@example.com", "password": "Synthetic-browser-route-123"}
    refresh_path = "/api/auth/refresh"
    logout_path = "/api/auth/logout"

    def cookie_from(response: httpx.Response):
        parsed: SimpleCookie[str] = SimpleCookie()
        parsed.load(response.headers["set-cookie"])
        cookie = parsed[cookie_name]
        assert cookie["path"] == "/api/auth"
        assert cookie["httponly"] is True
        assert cookie["samesite"] == "lax"
        assert cookie["secure"] is True
        return cookie

    async with (
        httpx.AsyncClient(transport=httpx.ASGITransport(app=app), base_url=app_host) as legacy,
        _standalone(settings.POSTGRES_DB, app_host=app_host) as native,
    ):
        missing_legacy = await legacy.post(refresh_path)
        missing = await native.post(refresh_path)
        assert missing.status_code == missing_legacy.status_code == 401
        assert missing.json() == missing_legacy.json()
        assert missing.headers.get("set-cookie") == missing_legacy.headers.get("set-cookie")

        registered = await legacy.post("/api/auth/register", json=credentials)
        assert registered.status_code == 201, registered.text
        user_id = registered.json()["id"]
        login = await legacy.post("/api/auth/login-json", json=credentials)
        assert login.status_code == 200, login.text
        original_bearer = login.json()["access_token"]
        initial = cookie_from(login).value
        signing_key = auth_secret_key()
        original_claims = jwt.decode(original_bearer, signing_key, algorithms=["HS256"])
        family = original_claims["session_family"]

        async with committed_database.begin() as writer:
            grant = await writer.scalar(select(Privilege).where(Privilege.code == "READ_ROLE"))
            assert grant is not None
            role = Role(code="native-refresh-selection", display_name="Synthetic selection", privileges=[grant])
            writer.add(role)
            await writer.flush()
            assignment = Assignment(user_id=user_id, role_id=role.id)
            writer.add(assignment)
            await writer.flush()
            role_id, assignment_id = role.id, assignment.id

        for endpoint in (refresh_path, logout_path):
            foreign = {"Origin": "https://foreign.example.test", "Cookie": f"{cookie_name}={initial}"}
            old = await legacy.post(endpoint, headers=foreign)
            denied = await native.post(endpoint, headers=foreign)
            assert denied.status_code == old.status_code == 403
            assert denied.json() == old.json()
            assert "set-cookie" not in denied.headers
        async with committed_database() as reader:
            rows = list(await reader.scalars(select(UserRefreshSession).where(UserRefreshSession.family_id == family)))
            assert len(rows) == 1 and rows[0].revoked_at is None

        expired_hint = auth_service.create_access_token(
            {**original_claims, "role_id": role_id}, -timedelta(minutes=1),
        )
        stale_hint = auth_service.create_access_token({**original_claims, "role_id": 2_147_483_647})
        forged_hint = jwt.encode(
            {**original_claims, "role_id": role_id}, "different-synthetic-signing-key-00001", algorithm="HS256",
        )
        same_authority = f"https://{native.base_url.netloc.decode()}"
        rotations = await asyncio.gather(*(
            native.post(refresh_path, headers={
                "Origin": same_authority,
                "Cookie": f'{cookie_name}="{initial}"',
                "Authorization": f"Bearer {hint}",
            }) for hint in (expired_hint, stale_hint, forged_hint)
        ))
        replacements, issued = set(), []
        for rotation in rotations:
            assert rotation.status_code == 200, rotation.text
            assert set(rotation.json()) == {"access_token", "token_type"}
            assert rotation.json()["token_type"] == "bearer"
            rotated = cookie_from(rotation)
            assert int(rotated["max-age"]) == settings.AUTH_REFRESH_TOKEN_EXPIRE_DAYS * 86_400
            replacements.add(rotated.value)
            bearer = rotation.json()["access_token"]
            claims = jwt.decode(bearer, signing_key, algorithms=["HS256"])
            assert claims["session_family"] == family and claims["user_id"] == user_id
            issued.append((bearer, claims))
        assert len(replacements) == 1 and initial not in replacements
        selected, stale, forged = (claims for _, claims in issued)
        assert selected["role_id"] == role_id and selected["assignment_id"] == assignment_id
        assert selected["role_name"] == "Synthetic selection"
        assert "role_id" not in stale and "assignment_id" not in stale
        assert forged["role_id"] == original_claims["role_id"] != role_id
        async with committed_database() as reader:
            rows = list(await reader.scalars(select(UserRefreshSession).where(UserRefreshSession.family_id == family)))
            assert len(rows) == 2 and sum(row.revoked_at is None for row in rows) == 1

        path = "/api/authorize/my-privileges"
        accepted = await native.get(path, headers={"Authorization": f"Bearer {issued[0][0]}"})
        assert accepted.status_code == 200 and accepted.json() == ["READ_ROLE"]
        revoked = await native.post(logout_path, headers={
            "Origin": same_authority, "Cookie": f"{cookie_name}={initial}",
        })
        assert revoked.status_code == 200
        cleared_cookie = cookie_from(revoked)
        assert cleared_cookie.value == "" and cleared_cookie["max-age"] == "0"
        assert parsedate_to_datetime(str(cleared_cookie["expires"])).utcoffset() == timedelta(0)
        for token in (original_bearer, *(bearer for bearer, _ in issued)):
            assert (await native.get(path, headers={"Authorization": f"Bearer {token}"})).status_code == 401
        retry = await native.post(refresh_path, headers={"Cookie": f"{cookie_name}={initial}"})
        assert retry.status_code == 401 and retry.json() == missing.json()
        idempotent = await native.post(logout_path)
        assert idempotent.status_code == 200 and idempotent.json() == revoked.json()
        assert cookie_from(idempotent)["max-age"] == "0"
